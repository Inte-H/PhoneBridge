package dev.abin.phonebridge;

import java.util.Arrays;
import java.util.EnumSet;
import java.util.List;
import java.util.Set;

/**
 * PhoneBridge's phone-side helper. The Mac app pushes it over adb and runs it
 * as the shell user with app_process, the way scrcpy runs its server, so
 * nothing is installed on the phone. On a rooted phone the companion app runs
 * it instead, as the same user, with serve-stdio:
 *
 * <pre>
 * app_process / dev.abin.phonebridge.Main serve SOCKET PREBUFFER_MS [mute-mic] [mute-sound]
 * app_process / dev.abin.phonebridge.Main serve-stdio PREBUFFER_MS [mute-mic] [mute-sound]
 * app_process / dev.abin.phonebridge.Main unmute
 * app_process / dev.abin.phonebridge.Main info
 * app_process / dev.abin.phonebridge.Main tone [seconds]
 * app_process / dev.abin.phonebridge.Main calls [seconds]
 * </pre>
 */
public final class Main {
    private Main() {
    }

    public static void main(String[] args) {
        int status = 0;
        try {
            run(args);
        } catch (Throwable error) {
            System.out.println("ERROR " + error);
            error.printStackTrace(System.out);
            status = 1;
        }
        // Binder and audio threads would otherwise keep app_process alive.
        System.exit(status);
    }

    private static void run(String[] args) throws Exception {
        String command = args.length > 0 ? args[0] : "";
        if (command.equals("serve-stdio")) {
            // Standard output carries the frames; notes would corrupt them.
            System.setOut(System.err);
        }
        ShellRuntime.install();
        switch (command) {
            case "serve":
                if (args.length < 3) {
                    throw new IllegalArgumentException("usage: serve SOCKET PREBUFFER_MS [mute-mic] [mute-sound]");
                }
                AudioServer.serve(args[1], Integer.parseInt(args[2]), mutes(args));
                break;
            case "serve-stdio":
                if (args.length < 2) {
                    throw new IllegalArgumentException("usage: serve-stdio PREBUFFER_MS [mute-mic] [mute-sound]");
                }
                AudioServer.serveStdio(Integer.parseInt(args[1]), mutes(args));
                break;
            case "unmute":
                DeviceMute.liftAll();
                break;
            case "info":
                Diagnostics.info();
                break;
            case "tone":
                Diagnostics.tone(args.length > 1 ? Integer.parseInt(args[1]) : 8);
                break;
            case "calls":
                Diagnostics.calls(args.length > 1 ? Integer.parseInt(args[1]) : 5);
                break;
            default:
                throw new IllegalArgumentException("usage: serve | serve-stdio | unmute | info | tone | calls");
        }
    }

    private static Set<DeviceMute.Part> mutes(String[] args) {
        List<String> options = Arrays.asList(args);
        Set<DeviceMute.Part> parts = EnumSet.noneOf(DeviceMute.Part.class);
        if (options.contains("mute-mic")) {
            parts.add(DeviceMute.Part.MIC);
        }
        if (options.contains("mute-sound")) {
            parts.add(DeviceMute.Part.SOUND);
        }
        return parts;
    }
}
