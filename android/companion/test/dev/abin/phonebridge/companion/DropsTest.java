package dev.abin.phonebridge.companion;

/** Runs with scripts/build-android-companion.sh, on the Mac's own JDK. */
public final class DropsTest {
    private DropsTest() {
    }

    public static void main(String[] args) {
        Drops drops = new Drops();
        check(drops.shouldUndo(5_000), "undoes a drop of debugging it didn't turn on itself");
        drops.turnedOn(10_000);
        check(!drops.shouldUndo(10_050), "leaves a refusal alone");
        check(drops.shouldUndo(60_000), "undoes a drop after it had been on");
        System.out.println("DropsTest: 3 passed");
    }

    private static void check(boolean ok, String what) {
        if (!ok) {
            throw new AssertionError(what);
        }
    }
}
