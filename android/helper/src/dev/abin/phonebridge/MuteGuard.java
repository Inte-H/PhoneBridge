package dev.abin.phonebridge;

import java.io.Closeable;
import java.io.IOException;

/**
 * A small process that outlives the helper and lifts its mutes if it is killed
 * in the middle of a call. It waits on a pipe that only the helper holds open.
 */
final class MuteGuard implements Closeable {
    static final String LIFT = "app_process / dev.abin.phonebridge.Main unmute";

    private final Process shell;

    MuteGuard(String lift) throws IOException {
        shell = new ProcessBuilder("sh", "-c", "trap '' HUP; read helper_gone; " + lift).start();
    }

    /** For when the mutes are already lifted. */
    @Override
    public void close() {
        shell.destroy();
    }
}
