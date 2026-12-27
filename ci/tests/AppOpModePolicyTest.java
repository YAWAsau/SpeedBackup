package com.xayah.dex;

public final class AppOpModePolicyTest {
    public static void main(String[] args) {
        // Legacy frameworks can omit a default-valued coarse row.
        if (!AppOpModePolicy.sharedLocationRow(0, true, 0, 3, 4, 4)) throw new AssertionError();
        for (int op : new int[]{0, 1}) {
            int pkg = op == 0 ? 0 : 3;
            if (!AppOpModePolicy.sharedLocationRow(op, true, 0, pkg, 4, 4)) throw new AssertionError();
            if (AppOpModePolicy.sharedLocationRow(op, false, 0, pkg, 4, 4)
                    || AppOpModePolicy.sharedLocationRow(op, true, 0, op == 0 ? 1 : 0, 4, 4)
                    || AppOpModePolicy.sharedLocationRow(op, true, 3, pkg, 4, 4)) throw new AssertionError();
            for (Integer other : new Integer[]{null, 0, 1, 2, 3}) {
                if (AppOpModePolicy.sharedLocationRow(op, true, 0, pkg, other, 4)
                        || AppOpModePolicy.sharedLocationRow(op, true, 0, pkg, 4, other)) throw new AssertionError();
            }
        }
        if (AppOpModePolicy.sharedLocationRow(2, true, 0, 3, 4, 4)) throw new AssertionError();
    }
}
