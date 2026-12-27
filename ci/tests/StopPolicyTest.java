package com.xayah.dex;

public final class StopPolicyTest {
    private static void assertEquals(Object expected, Object actual) {
        if (!expected.equals(actual)) throw new AssertionError(expected + " != " + actual);
    }

    public static void main(String[] args) throws Exception {
        observerFallback();
        observerProtocol();
        observerFifo();
        observerTaskTail();
        observerFailure();
        observerDrain();
        backoffHonorsDeadline();
        deathEvents();
        StopPolicy.RespawnWindow burst = new StopPolicy.RespawnWindow(100, 4);
        assertEquals(550L, burst.remaining(100, 4, false));
        assertEquals(1L, burst.remaining(649, 4, false));
        assertEquals(550L, burst.remaining(650, 5, false));
        assertEquals(550L, burst.remaining(1200, 5, true));
        assertEquals(0L, burst.remaining(1750, 5, false));
        StopPolicy.RespawnWindow noisy = new StopPolicy.RespawnWindow(100, 0);
        assertEquals(50L, noisy.remaining(2250, 6, true));
        assertEquals(0L, noisy.remaining(2300, 7, true));
        binderAndPidOnlyHints();
        binderFirst();
        try {
            shellFailurePropagates();
            throw new AssertionError("shell failure suppressed");
        } catch (java.io.IOException expected) {
            // Both operations failed.
        }
    }

    private static void observerProtocol() {
        java.util.List<String> audit = new java.util.ArrayList<>();
        String a = "PROCESS_OBSERVER_EVENT pid=12";
        String b = "CGROUP_FREEZE_PRIMARY_REFRESH_DONE ok=true";
        assertEquals(StopPolicy.ObserverReply.SAFE,
                StopPolicy.forwardObserver(() -> "SAFE\n" + a + "\n" + b + "\n", audit::add));
        assertEquals(java.util.Arrays.asList(a, b), audit);
        audit.clear();
        assertEquals(StopPolicy.ObserverReply.NOOP, StopPolicy.forwardObserver(() -> "NOOP", audit::add));
        assertEquals(StopPolicy.ObserverReply.HARD,
                StopPolicy.forwardObserver(() -> "HARD\n" + a, audit::add));
        assertEquals(java.util.Collections.singletonList(a), audit);
        audit.clear();
        for (String invalid : new String[]{null, "", "safe", "SAFE ", "NOOP ", "COVERED", "RESCAN",
                "INVALIDATED", "true", "SAFE\r\n", "SAFE\n\n", "SAFE\n" + a + "\nHARD",
                "SAFE\n" + a + "\nCGROUP_OTHER", "SAFE\n" + a + "\r", "SAFE\n" + b + "\u0000",
                "SAFE\n" + a + "\u2028HARD", "SAFE\n" + b + "\ufffd", "NOOP\nx"}) {
            assertEquals(StopPolicy.ObserverReply.HARD,
                    StopPolicy.forwardObserver(() -> invalid, audit::add));
        }
        int[] attempts = {0};
        assertEquals(StopPolicy.ObserverReply.HARD, StopPolicy.forwardObserver(() -> {
            attempts[0]++;
            throw new java.net.SocketTimeoutException();
        }, audit::add));
        assertEquals(1, attempts[0]);
        assertEquals(0, audit.size());
        assertEquals(StopPolicy.ObserverReply.HARD, StopPolicy.forwardObserver(() -> {
            throw new InterruptedException();
        }, audit::add));
        assertEquals(true, Thread.interrupted());
        StopPolicy.Subscription sub = new StopPolicy.Subscription();
        assertEquals(false, sub.ready(true));
        sub.note("PROCESS_OBSERVER_SUBSCRIPTION idle=true");
        assertEquals(false, sub.ready(false));
        assertEquals(true, sub.ready(true));
        sub.note("PROCESS_OBSERVER_SUBSCRIPTION idle=false");
        assertEquals(false, sub.ready(true));
        sub = new StopPolicy.Subscription();
        sub.note("PROCESS_OBSERVER_SUBSCRIPTION idle=false");
        assertEquals(false, sub.ready(true));
        sub.note("PROCESS_OBSERVER_SUBSCRIPTION idle=true");
        assertEquals(false, sub.ready(true));
    }

    private static void waitFor(java.util.concurrent.CountDownLatch signal) {
        try {
            if (!signal.await(3, java.util.concurrent.TimeUnit.SECONDS)) throw new AssertionError("timeout");
        } catch (InterruptedException e) { throw new AssertionError(e); }
    }

    private static void observerFifo() {
        StopPolicy.ObserverQueue one = StopPolicy.ObserverQueue.acquire(0, "app");
        StopPolicy.ObserverQueue two = StopPolicy.ObserverQueue.acquire(0, "app");
        StopPolicy.ObserverQueue other = StopPolicy.ObserverQueue.acquire(10, "app");
        java.util.concurrent.CountDownLatch entered = new java.util.concurrent.CountDownLatch(1);
        java.util.concurrent.CountDownLatch resume = new java.util.concurrent.CountDownLatch(1);
        java.util.List<String> events = java.util.Collections.synchronizedList(new java.util.ArrayList<>());
        Runnable failure = () -> events.add("unexpected-failure");
        one.submit(() -> {
            events.add("start");
            entered.countDown();
            waitFor(resume);
        }, failure);
        waitFor(entered);
        two.submit(() -> events.add("bound"), failure);
        one.submit(() -> events.add("leaf"), failure);
        two.submit(() -> events.add("death"), failure);
        one.release();
        other.submit(() -> events.add("other-user"), failure);
        assertEquals(true, other.awaitReady(1500));
        assertEquals(false, two.ready());
        assertEquals(false, two.awaitReady(1));
        assertEquals(java.util.Arrays.asList("start", "other-user"), events);
        resume.countDown();
        assertEquals(true, two.awaitReady(1500));
        assertEquals(java.util.Arrays.asList("start", "other-user", "bound", "leaf", "death"), events);
        two.release();
        other.release();
    }

    private static void observerTaskTail() {
        StopPolicy.ObserverQueue q = StopPolicy.ObserverQueue.acquire(0, "tasks");
        StopPolicy.ObserverQueue shared = StopPolicy.ObserverQueue.acquire(0, "tasks");
        Object first = new Object(), second = new Object();
        java.util.concurrent.CountDownLatch entered = new java.util.concurrent.CountDownLatch(1);
        java.util.concurrent.CountDownLatch resume = new java.util.concurrent.CountDownLatch(1);
        java.util.List<String> events = new java.util.ArrayList<>();
        Runnable failure = () -> { throw new AssertionError("unexpected failure"); };
        q.submit(first, "task", 2, () -> {
            events.add("running");
            entered.countDown();
            waitFor(resume);
        }, failure);
        waitFor(entered);
        for (int i = 0; i < 512; i++) {
            String frame = "pending-" + i;
            q.submit(first, "task", 2, () -> events.add(frame), failure);
        }
        shared.submit(second, "task", 2, () -> events.add("other-session"), failure);
        q.submit(first, "task", 2, () -> events.add("first"), failure);
        q.submit(first, "other", 2, () -> events.add("other-callback"), failure);
        q.submit(first, "other", 3, () -> events.add("other-code"), failure);
        q.submit(first, null, 0, () -> events.add("death"), failure);
        q.submit(first, null, 0, () -> events.add("gap"), failure);
        q.submit(first, "other", 3, () -> events.add("after-gap"), failure);
        assertEquals(false, q.failed());
        assertEquals(false, q.drainAccepted(1));
        q.release();
        resume.countDown();
        assertEquals(true, shared.drainAccepted(1500));
        assertEquals(true, shared.awaitReady(1500));
        assertEquals(java.util.Arrays.asList("running", "pending-511", "other-session", "first",
                "other-callback", "other-code", "death", "gap", "after-gap"), events);
        shared.release();
    }

    private static void observerDrain() {
        StopPolicy.ObserverQueue q = StopPolicy.ObserverQueue.acquire(0, "drain");
        java.util.concurrent.CountDownLatch entered = new java.util.concurrent.CountDownLatch(1);
        java.util.concurrent.CountDownLatch resume = new java.util.concurrent.CountDownLatch(1);
        java.util.concurrent.atomic.AtomicBoolean completed = new java.util.concurrent.atomic.AtomicBoolean();
        q.submit(() -> {
            // A worker cannot wait on itself while handling a callback.
            assertEquals(false, q.drainAccepted(10000));
            entered.countDown();
            waitFor(resume);
            completed.set(true);
        }, () -> { throw new AssertionError("unexpected failure"); });
        waitFor(entered);
        assertEquals(false, q.drainAccepted(1));
        resume.countDown();
        assertEquals(true, q.drainAccepted(1500));
        assertEquals(true, completed.get());
        assertEquals(true, q.awaitReady(1500));
        q.release();
    }

    private static void observerFailure() {
        for (int mode = 0; mode < 3; mode++) {
            final int scenario = mode;
            StopPolicy.ObserverQueue q = StopPolicy.ObserverQueue.acquire(0, "guard" + mode);
            java.util.concurrent.CountDownLatch entered = new java.util.concurrent.CountDownLatch(1);
            java.util.concurrent.CountDownLatch resume = new java.util.concurrent.CountDownLatch(1);
            java.util.concurrent.CountDownLatch failed = new java.util.concurrent.CountDownLatch(1);
            java.util.concurrent.atomic.AtomicInteger calls = new java.util.concurrent.atomic.AtomicInteger();
            q.submit(() -> {
                entered.countDown();
                waitFor(resume);
                if (scenario == 0) {
                    q.hard();
                    failed.countDown();
                } else if (scenario == 1) {
                    throw new IllegalStateException("transport failure");
                }
            }, failed::countDown);
            waitFor(entered);
            for (int i = 0; i < (mode == 2 ? 257 : 1); i++) q.submit(calls::incrementAndGet, failed::countDown);
            if (mode == 2) waitFor(failed);
            resume.countDown();
            waitFor(failed);
            q.submit(calls::incrementAndGet, failed::countDown);
            assertEquals(true, q.failed());
            assertEquals(false, q.ready());
            assertEquals(false, q.awaitReady(100));
            assertEquals(0, calls.get());
            q.release();
        }
    }

    private static void observerFallback() {
        assertEquals(false, StopPolicy.allowsObserverFallback("role-freeze"));
        assertEquals(true, StopPolicy.allowsObserverFallback("cgroup-freeze"));
        assertEquals(true, StopPolicy.allowsObserverFallback("guard-stop"));
    }

    private static void backoffHonorsDeadline() {
        long[] expected = {4, 8, 16, 32, 32, 8, 0};
        long remaining = 100;
        for (int i = 0; i < expected.length; i++) {
            long ms = StopPolicy.delayMs(i, remaining);
            assertEquals(expected[i], ms);
            remaining -= ms;
        }
        assertEquals(0L, StopPolicy.delayMs(9, -1));
    }

    private static void deathEvents() throws Exception {
        StopPolicy.DeathEvents events = new StopPolicy.DeathEvents();
        StopPolicy.DeathEvents.Waiter w = events.watch(10001);
        try (StopPolicy.DeathEvents.Waiter ignored = w) {
            long seen = w.snapshot();
            events.died(10002, 32);
            assertEquals(seen, w.snapshot());
            // Death between snapshot and entering wait must not be lost.
            events.died(10001, 31);
            long start = System.nanoTime();
            w.await(seen, 3000);
            assertEquals(true, System.nanoTime() - start < 1500000000L);
            // Holding the monitor forces the notifier to run after wait releases it.
            Thread sender = new Thread(() -> events.died(10001, 31));
            synchronized (w) {
                seen = w.snapshot();
                sender.start();
                start = System.nanoTime();
                w.await(seen, 3000);
                assertEquals(seen + 1, w.snapshot());
                assertEquals(true, System.nanoTime() - start < 1500000000L);
            }
            sender.join();
            seen = w.snapshot();
            long deadline = System.nanoTime() + 22000000L;
            int attempt = 0;
            while (true) {
                long delay = StopPolicy.delayMs(attempt++, (deadline - System.nanoTime() + 999999L) / 1000000L);
                if (delay == 0) break;
                w.await(seen, delay);
            }
            assertEquals(true, System.nanoTime() >= deadline);
            assertEquals(seen, w.snapshot());
            Thread.currentThread().interrupt();
            try {
                w.await(seen, 32);
                throw new AssertionError("interrupt lost");
            } catch (InterruptedException expected) { }
        }
        long closed = w.snapshot();
        events.died(10001, 31);
        assertEquals(closed, w.snapshot());
    }

    private static void binderAndPidOnlyHints() throws Exception {
        StopPolicy.DeathEvents events = new StopPolicy.DeathEvents();
        try (StopPolicy.DeathEvents.Waiter known = events.watch(10001, 31, 32);
             StopPolicy.DeathEvents.Waiter unresolved = events.watch(-1, 33)) {
            long beforeBinder = known.snapshot();
            events.died(10002, 31); // Explicit conflicting UID wins over reused PID.
            events.died(-1, 34);
            events.died(-1, -1);
            assertEquals(beforeBinder, known.snapshot());
            assertEquals(0L, unresolved.snapshot());
            events.died(-1, 32); // logd while the Binder call is outstanding.
            known.await(beforeBinder, 100);
            assertEquals(beforeBinder + 1, known.snapshot());
            assertEquals(0L, unresolved.snapshot());
            events.died(10003, 33);
            assertEquals(1L, unresolved.snapshot());
            assertEquals(beforeBinder + 1, known.snapshot());
            events.died(10001, 35); // Replacement PID with a verified matching UID.
            assertEquals(beforeBinder + 2, known.snapshot());
        }
    }

    private static void binderFirst() throws Exception {
        StringBuilder calls = new StringBuilder();
        StopPolicy.restart(() -> calls.append("B"), () -> { throw new AssertionError("unexpected shell"); });
        StopPolicy.restart(() -> { calls.append("B"); throw new Exception(); }, () -> calls.append("S"));
        assertEquals("BBS", calls.toString());
    }

    private static void shellFailurePropagates() throws Exception {
        StopPolicy.restart(() -> { throw new Exception(); }, () -> { throw new java.io.IOException(); });
    }
}
