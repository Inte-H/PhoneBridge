package dev.abin.phonebridge.companion;

/** Runs with scripts/build-android-companion.sh, on the Mac's own JDK. */
public final class DropsTest {
    private DropsTest() {
    }

    public static void main(String[] args) {
        Drops drops = new Drops();
        check(!drops.changed(false, 1_000), "leaves a refusal seen only once it was over alone");
        check(!drops.changed(true, 2_000), "has nothing to do while it is on");
        check(!drops.changed(false, 2_010), "leaves a refusal alone, whoever turned it on");
        drops.changed(true, 3_000);
        drops.changed(true, 4_400);
        check(drops.changed(false, 4_500), "undoes a drop soon after joining a network");
        check(!drops.changed(false, 9_000), "undoes it once");
        System.out.println("DropsTest: 5 passed");
    }

    private static void check(boolean ok, String what) {
        if (!ok) {
            throw new AssertionError(what);
        }
    }
}
