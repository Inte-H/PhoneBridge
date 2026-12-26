package dev.abin.phonebridge;

import java.io.File;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.concurrent.TimeUnit;

/** Runs with scripts/test-android-helper.sh; starts and kills a second JVM in place of the helper. */
public final class MuteGuardTest {
    private MuteGuardTest() {
    }

    public static void main(String[] args) throws Exception {
        if (args.length > 0) {
            holdAGuard(args[0]);
            return;
        }
        Path folder = Files.createTempDirectory("mute-guard");
        try {
            liftsTheMutesOfAKilledHelper(folder.resolve("killed").toFile());
            doesNothingOnceClosed(folder.resolve("closed").toFile());
        } finally {
            for (File file : folder.toFile().listFiles()) {
                file.delete();
            }
            folder.toFile().delete();
        }
        System.out.println("MuteGuardTest: 2 passed");
    }

    private static void holdAGuard(String mark) throws Exception {
        new MuteGuard("touch '" + mark + "'");
        System.out.println("ready");
        Thread.sleep(60_000);
    }

    private static void liftsTheMutesOfAKilledHelper(File mark) throws Exception {
        Process helper = new ProcessBuilder(System.getProperty("java.home") + "/bin/java",
                "-cp", System.getProperty("java.class.path"), MuteGuardTest.class.getName(), mark.getPath()).start();
        check(helper.getInputStream().read() == 'r', "the stand-in helper started");
        check(!mark.exists(), "nothing happens while the helper lives");
        helper.destroyForcibly().waitFor(5, TimeUnit.SECONDS);
        check(appears(mark), "the guard acts once the helper is killed");
    }

    private static void doesNothingOnceClosed(File mark) throws Exception {
        new MuteGuard("touch '" + mark + "'").close();
        Thread.sleep(500);
        check(!mark.exists(), "a closed guard leaves the phone alone");
    }

    private static boolean appears(File file) throws InterruptedException {
        for (int i = 0; i < 50 && !file.exists(); i++) {
            Thread.sleep(100);
        }
        return file.exists();
    }

    private static void check(boolean condition, String what) {
        if (!condition) {
            throw new AssertionError(what);
        }
    }
}
