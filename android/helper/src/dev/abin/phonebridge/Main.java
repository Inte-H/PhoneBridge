package dev.abin.phonebridge;

/**
 * PhoneBridge's phone-side helper. The Mac app pushes it over adb and runs it
 * as the shell user with app_process, the way scrcpy runs its server, so
 * nothing is installed on the phone. On a rooted phone the companion app runs
 * it instead, as the same user, with serve-stdio:
 *
 * <pre>
 * app_process / dev.abin.phonebridge.Main serve SOCKET PREBUFFER_MS [mute-mic]
 * app_process / dev.abin.phonebridge.Main serve-stdio PREBUFFER_MS [mute-mic]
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
                    throw new IllegalArgumentException("usage: serve SOCKET PREBUFFER_MS [mute-mic]");
                }
                boolean muteMic = args.length > 3 && args[3].equals("mute-mic");
                AudioServer.serve(args[1], Integer.parseInt(args[2]), muteMic);
                break;
            case "serve-stdio":
                if (args.length < 2) {
                    throw new IllegalArgumentException("usage: serve-stdio PREBUFFER_MS [mute-mic]");
                }
                AudioServer.serveStdio(Integer.parseInt(args[1]), args.length > 2 && args[2].equals("mute-mic"));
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
                throw new IllegalArgumentException("usage: serve | serve-stdio | info | tone | calls");
        }
    }
}
