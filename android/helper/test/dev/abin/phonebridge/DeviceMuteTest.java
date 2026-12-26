package dev.abin.phonebridge;

/** Runs with scripts/test-android-helper.sh, on the Mac's own JDK. */
public final class DeviceMuteTest {
    private DeviceMuteTest() {
    }

    public static void main(String[] args) {
        leavesTheMicAloneUntilTheMacIsHeard();
        mutesOnceTheMacIsHeard();
        setsTheMuteAgainPeriodically();
        givesTheMicBackWhenTheMacGoesQuiet();
        mutesAgainWhenTheMacReturns();
        asksForQualcommsDeviceMute();
        System.out.println("DeviceMuteTest: 6 passed");
    }

    private static void leavesTheMicAloneUntilTheMacIsHeard() {
        DeviceMute mic = new DeviceMute(DeviceMute.Part.MIC);
        check(step(mic, 0) == DeviceMute.Step.NONE, "nothing happens before the Mac's audio arrives");
        check(step(mic, 60_000) == DeviceMute.Step.NONE, "nor later, if it never does");
        check(!mic.isMuted(), "the phone's mic stays on");
    }

    private static void mutesOnceTheMacIsHeard() {
        DeviceMute mic = new DeviceMute(DeviceMute.Part.MIC);
        mic.heardMac(1_000);
        check(step(mic, 1_000) == DeviceMute.Step.MUTE, "mutes as soon as the Mac is heard");
        check(mic.isMuted(), "and says so");
        mic.heardMac(1_100);
        check(step(mic, 1_100) == DeviceMute.Step.NONE, "doesn't repeat itself right away");
    }

    private static void setsTheMuteAgainPeriodically() {
        DeviceMute mic = new DeviceMute(DeviceMute.Part.MIC);
        mic.heardMac(0);
        step(mic, 0);
        mic.heardMac(DeviceMute.REFRESH_MS - 1);
        check(step(mic, DeviceMute.REFRESH_MS - 1) == DeviceMute.Step.NONE, "waits for the refresh");
        mic.heardMac(DeviceMute.REFRESH_MS);
        check(step(mic, DeviceMute.REFRESH_MS) == DeviceMute.Step.MUTE, "sets the mute again");
    }

    private static void givesTheMicBackWhenTheMacGoesQuiet() {
        DeviceMute mic = new DeviceMute(DeviceMute.Part.MIC);
        mic.heardMac(0);
        step(mic, 0);
        check(step(mic, DeviceMute.MAC_QUIET_MS - 1) == DeviceMute.Step.NONE, "a short pause is fine");
        check(step(mic, DeviceMute.MAC_QUIET_MS) == DeviceMute.Step.UNMUTE, "a longer one gives the mic back");
        check(!mic.isMuted(), "and says so");
        check(step(mic, DeviceMute.MAC_QUIET_MS + 10_000) == DeviceMute.Step.NONE, "only once");
    }

    private static void mutesAgainWhenTheMacReturns() {
        DeviceMute mic = new DeviceMute(DeviceMute.Part.MIC);
        mic.heardMac(0);
        step(mic, 0);
        step(mic, DeviceMute.MAC_QUIET_MS);
        mic.heardMac(10_000);
        check(step(mic, 10_000) == DeviceMute.Step.MUTE, "the Mac is back, so the phone's mic goes again");
    }

    private static void asksForQualcommsDeviceMute() {
        check(DeviceMute.parameters(DeviceMute.Part.MIC, true).equals("device_mute=true;direction=tx"), "mic off");
        check(DeviceMute.parameters(DeviceMute.Part.MIC, false).equals("device_mute=false;direction=tx"), "mic on");
        check(DeviceMute.parameters(DeviceMute.Part.SOUND, true).equals("device_mute=true;direction=rx"), "sound off");
        check(DeviceMute.parameters(DeviceMute.Part.SOUND, false).equals("device_mute=false;direction=rx"), "sound on");
    }

    private static DeviceMute.Step step(DeviceMute mute, long now) {
        DeviceMute.Step step = mute.next(now);
        if (step != DeviceMute.Step.NONE) {
            mute.applied(step == DeviceMute.Step.MUTE);
        }
        return step;
    }

    private static void check(boolean condition, String what) {
        if (!condition) {
            throw new AssertionError(what);
        }
    }
}
