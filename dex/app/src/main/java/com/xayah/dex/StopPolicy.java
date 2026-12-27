package com.xayah.dex;

final class StopPolicy {
    private StopPolicy() {}

    static final String ROLE_FREEZE = "role-freeze";

    // A role observer may outlive the app scope. It can only refresh that
    // scope, never create its own freeze or fall back to stopping the app.
    static boolean allowsObserverFallback(String action) {
        return !ROLE_FREEZE.equals(action);
    }

    static long delayMs(int attempt, long remaining) {
        return Math.max(0L, Math.min(remaining, 4L << Math.min(attempt, 3)));
    }

    static final String SUBSCRIPTION_READY = "subscription-ready";
    static final String GAP_PREFIX = "gap-reconcile-";

    // Native owns the verdict. Validate the entire frame before emitting any
    // audit line so a damaged reply cannot leave a misleading success record.
    enum ObserverReply { SAFE, HARD, NOOP }

    static ObserverReply forwardObserver(java.util.concurrent.Callable<String> request,
                                   java.util.function.Consumer<String> audit) {
        try {
            String raw = request.call();
            if (raw == null || raw.isEmpty()) return ObserverReply.HARD;
            int end = raw.endsWith("\n") ? raw.length() - 1 : raw.length();
            String[] lines = raw.substring(0, end).split("\n", -1);
            ObserverReply verdict = ObserverReply.valueOf(lines[0]);
            for (int i = 1; i < lines.length; i++) {
                String line = lines[i];
                if (!line.startsWith("PROCESS_OBSERVER_")
                        && !line.startsWith("CGROUP_FREEZE_PRIMARY_")) return ObserverReply.HARD;
                for (int j = 0; j < line.length(); j++) {
                    char c = line.charAt(j);
                    if (Character.isISOControl(c) || c == '\u2028' || c == '\u2029' || c == '\ufffd') return ObserverReply.HARD;
                }
            }
            for (int i = 1; i < lines.length; i++) audit.accept(lines[i]);
            return verdict;
        } catch (InterruptedException interrupted) {
            Thread.currentThread().interrupt();
            return ObserverReply.HARD;
        } catch (Exception | LinkageError failed) {
            return ObserverReply.HARD;
        }
    }

    // A SAFE event can also mean that native has protected a live process.
    // The subscription must independently attest idle for provider admission.
    static final class Subscription {
        private int reports;
        private boolean idle;
        void note(String line) {
            if (!line.startsWith("PROCESS_OBSERVER_SUBSCRIPTION ")) return;
            reports++;
            idle = "PROCESS_OBSERVER_SUBSCRIPTION idle=true".equals(line);
        }
        boolean ready(boolean safe) { return safe && reports == 1 && idle; }
    }

    // All sources of a (user, package) serialize on the same FIFO, even
    // during overlapping subscriptions. A small shared pool avoids spawning
    // a thread per installed app on each global task-stack notification.
    static final class ObserverQueue {
        private static final java.util.Map<String, ObserverQueue> ACTIVE = new java.util.HashMap<>();
        private static final java.util.concurrent.Executor WORKERS =
                java.util.concurrent.Executors.newFixedThreadPool(8, r -> daemon(r, "observer-work"));
        private static final java.util.concurrent.Executor FAILURES =
                java.util.concurrent.Executors.newSingleThreadExecutor(r -> daemon(r, "observer-hard"));
        private static Thread daemon(Runnable r, String name) {
            Thread thread = new Thread(r, name);
            thread.setDaemon(true);
            return thread;
        }
        private static final class Work {
            final Object session;
            final String task;
            final int code;
            final Runnable action;
            final Runnable failure;

            Work(Object session, String task, int code, Runnable action, Runnable failure) {
                this.session = session;
                this.task = task;
                this.code = code;
                this.action = action;
                this.failure = failure;
            }
        }
        private final java.util.ArrayDeque<Work> pending = new java.util.ArrayDeque<>();
        private final String key;
        private int owners;
        private long submitted;
        private long completed;
        private Thread worker;
        private boolean scheduled;
        private volatile boolean failed;

        private ObserverQueue(String key) { this.key = key; }
        static ObserverQueue acquire(int user, String pkg) {
            synchronized (ACTIVE) {
                String key = user + ":" + pkg;
                ObserverQueue queue = ACTIVE.get(key);
                if (queue == null) ACTIVE.put(key, queue = new ObserverQueue(key));
                queue.owners++;
                return queue;
            }
        }
        void release() {
            synchronized (ACTIVE) {
                if (--owners == 0 && !scheduled) ACTIVE.remove(key, this);
            }
        }
        boolean ready() {
            synchronized (ACTIVE) { return !failed && !scheduled; }
        }
        boolean awaitReady(long ms) { return await(ms, false); }
        boolean drainAccepted(long ms) { return await(ms, true); }
        private boolean await(long ms, boolean prefixOnly) {
            long until = System.nanoTime() + java.util.concurrent.TimeUnit.MILLISECONDS.toNanos(ms);
            synchronized (ACTIVE) {
                long last = submitted;
                if (worker == Thread.currentThread()) return false;
                while ((prefixOnly ? completed < last : scheduled) && !failed) {
                    long left = until - System.nanoTime();
                    if (left <= 0) return false;
                    try {
                        java.util.concurrent.TimeUnit.NANOSECONDS.timedWait(ACTIVE, left);
                    } catch (InterruptedException interrupted) {
                        Thread.currentThread().interrupt();
                        return false;
                    }
                }
                return !failed;
            }
        }
        boolean failed() { return failed; }
        void hard() {
            synchronized (ACTIVE) {
                failed = true;
                ACTIVE.notifyAll();
            }
        }

        void submit(Runnable action, Runnable failure) {
            submit(null, null, 0, action, failure);
        }

        void submit(Object session, String task, int code, Runnable action, Runnable failure) {
            synchronized (ACTIVE) {
                if (failed || owners == 0) return;
                Work tail = pending.peekLast();
                // Replace only the unstarted tail, keeping its sequence slot.
                // The newest frame supplies a fresh snapshot on NOOP.
                if (session != null && task != null && tail != null && session == tail.session
                        && code == tail.code && task.equals(tail.task)) {
                    pending.removeLast();
                    pending.addLast(new Work(session, task, code, action, failure));
                    return;
                }
                if (pending.size() >= 256) {
                    hard();
                    FAILURES.execute(failure);
                    return;
                }
                submitted++;
                pending.addLast(new Work(session, task, code, action, failure));
                if (!scheduled) {
                    scheduled = true;
                    WORKERS.execute(this::drain);
                }
            }
        }
        private void drain() {
            for (;;) {
                Work next;
                synchronized (ACTIVE) {
                    if (failed) pending.clear();
                    next = pending.pollFirst();
                    if (next == null) {
                        worker = null;
                        scheduled = false;
                        ACTIVE.notifyAll();
                        if (owners == 0) ACTIVE.remove(key, this);
                        return;
                    }
                    worker = Thread.currentThread();
                }
                try { next.action.run(); }
                catch (Throwable error) {
                    hard();
                    FAILURES.execute(next.failure);
                }
                synchronized (ACTIVE) {
                    completed++;
                    ACTIVE.notifyAll();
                }
            }
        }
    }

    // One short-lived monitor per verification. No Binder or proc work under either lock.
    static final class DeathEvents {
        private final java.util.ArrayList<Waiter> active = new java.util.ArrayList<>();

        synchronized Waiter watch(int uid, int... originalPids) {
            Waiter waiter = new Waiter(uid, originalPids);
            active.add(waiter);
            return waiter;
        }

        synchronized void died(int uid, int pid) {
            for (int i = 0; i < active.size(); i++) {
                Waiter w = active.get(i);
                if (w.matches(uid, pid)) w.signal();
            }
        }

        final class Waiter implements AutoCloseable {
            private final int uid;
            private final int[] originalPids;
            private long sequence;

            private Waiter(int uid, int[] originalPids) {
                this.uid = uid;
                this.originalPids = originalPids;
            }

            private boolean matches(int eventUid, int pid) {
                if (uid >= 0 && eventUid >= 0) return uid == eventUid;
                // Android's am_proc_died carries no UID. Only an original
                // target PID can wake us in that case or if UID lookup failed.
                if (pid <= 1) return false;
                for (int target : originalPids) if (pid == target) return true;
                return false;
            }

            synchronized long snapshot() { return sequence; }
            private synchronized void signal() {
                sequence++;
                notifyAll();
            }

            synchronized void await(long seen, long delay) throws InterruptedException {
                // Spurious wakeups also lead to a full rescan and deadline check.
                if (delay > 0 && sequence == seen) wait(delay);
            }

            @Override public void close() {
                synchronized (DeathEvents.this) { active.remove(this); }
            }
        }
    }

    // Only a concrete post-stop restart may enter this window. Death
    // notifications are hints, never proof of absence or permission to clear.
    static final class RespawnWindow {
        private static final long QUIET_MS = 550;
        private final long deadline;
        private long quietAt;
        private long sequence;
        RespawnWindow(long now, long sequence) {
            this.deadline = now + 2200;
            this.quietAt = now + QUIET_MS;
            this.sequence = sequence;
        }
        long remaining(long now, long seen, boolean changed) {
            if (changed || seen != sequence) {
                sequence = seen;
                quietAt = now + QUIET_MS;
            }
            return Math.max(0, Math.min(deadline, quietAt) - now);
        }
    }

    interface Action { void run() throws Exception; }

    static void restart(Action binder, Action shell) throws Exception {
        try {
            binder.run();
        } catch (Exception unavailable) {
            shell.run();
        }
    }
}
