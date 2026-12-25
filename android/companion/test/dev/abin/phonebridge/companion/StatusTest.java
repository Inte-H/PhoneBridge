package dev.abin.phonebridge.companion;

/** Runs with scripts/build-android-companion.sh, on the Mac's own JDK. */
public final class StatusTest {
    private StatusTest() {
    }

    public static void main(String[] args) {
        check(Status.of(false, true, true, false), Status.SWITCHED_OFF, "leaves the setting alone when switched off");
        check(Status.of(false, true, true, true), Status.SWITCHED_OFF, "even if debugging is already on");
        check(Status.of(true, false, false, false), Status.NEEDS_PERMISSION, "asks for the permission first");
        check(Status.of(true, true, false, false), Status.NEEDS_DEVELOPER_OPTIONS, "then for developer options");
        check(Status.of(true, true, true, false), Status.READY, "is ready with both");
        check(Status.of(true, true, true, true), Status.ON, "has nothing to do once it is on");
        System.out.println("StatusTest: 6 passed");
    }

    private static void check(Status actual, Status expected, String what) {
        if (actual != expected) {
            throw new AssertionError(what + ": " + actual);
        }
    }
}
