package dev.abin.phonebridge;

import java.io.Closeable;
import java.util.EnumSet;
import java.util.Set;

/** Runs with scripts/test-android-helper.sh, on the Mac's own JDK. */
public final class PhoneMutesTest {
    private static final Set<DeviceMute.Part> BOTH = EnumSet.allOf(DeviceMute.Part.class);
    private static final byte[] VOICE = {0, 0, 12, 0};

    private PhoneMutesTest() {
    }

    public static void main(String[] args) throws Exception {
        silencesThePhoneOnlyWhileTheMacCarriesTheCall();
        givesTheSoundBackWhenTheCallOrTheConnectionEnds();
        givesTheSoundBackWhenTheMacGoesQuiet();
        leavesAlonePartsThatAreSwitchedOff();
        keepsThePhonesSoundWhileTheMacGetsNone();
        keepsTheGuardWhenUnmutingFails();
        triesAFailedUnmuteAgain();
        needsNoGuardAfterARefusedMute();
        reportsAPhoneThatRefusesOnce();
        System.out.println("PhoneMutesTest: 9 passed");
    }

    private static void silencesThePhoneOnlyWhileTheMacCarriesTheCall() {
        FakePhone phone = new FakePhone();
        PhoneMutes mutes = new PhoneMutes(phone, BOTH);
        mutes.follow(0);
        check(phone.muted.isEmpty() && !phone.guarded, "nothing before the Mac's audio arrives");
        macTalksAndListens(mutes, 100);
        mutes.follow(100);
        check(phone.muted.equals(BOTH), "then the phone's microphone and sound go");
        check(phone.guarded, "with a guard in place");
    }

    private static void givesTheSoundBackWhenTheCallOrTheConnectionEnds() throws Exception {
        FakePhone phone = new FakePhone();
        PhoneMutes mutes = new PhoneMutes(phone, BOTH);
        macTalksAndListens(mutes, 0);
        mutes.follow(0);
        mutes.close();
        check(phone.muted.isEmpty(), "everything is back");
        check(!phone.guarded, "and the guard isn't needed any more");
    }

    private static void givesTheSoundBackWhenTheMacGoesQuiet() {
        FakePhone phone = new FakePhone();
        PhoneMutes mutes = new PhoneMutes(phone, BOTH);
        macTalksAndListens(mutes, 0);
        mutes.follow(0);
        mutes.follow(DeviceMute.MAC_QUIET_MS);
        check(phone.muted.isEmpty(), "a Mac that is asleep or out of reach doesn't keep the phone silent");
    }

    private static void leavesAlonePartsThatAreSwitchedOff() throws Exception {
        FakePhone phone = new FakePhone();
        try (PhoneMutes mutes = new PhoneMutes(phone, EnumSet.of(DeviceMute.Part.MIC))) {
            macTalksAndListens(mutes, 0);
            mutes.follow(0);
            check(phone.muted.equals(EnumSet.of(DeviceMute.Part.MIC)), "only the microphone");
        }
        FakePhone untouched = new FakePhone();
        try (PhoneMutes mutes = new PhoneMutes(untouched, EnumSet.noneOf(DeviceMute.Part.class))) {
            macTalksAndListens(mutes, 0);
            mutes.follow(0);
        }
        check(untouched.requests == 0, "with both settings off the phone is never asked");
    }

    private static void keepsThePhonesSoundWhileTheMacGetsNone() {
        FakePhone phone = new FakePhone();
        PhoneMutes mutes = new PhoneMutes(phone, BOTH);
        mutes.heardMac(0);
        mutes.follow(0);
        check(phone.muted.equals(EnumSet.of(DeviceMute.Part.MIC)), "the caller isn't captured, so the phone plays them");
        mutes.sentToMac(50, new byte[4], 4);
        mutes.heardMac(50);
        mutes.follow(50);
        check(phone.muted.equals(EnumSet.of(DeviceMute.Part.MIC)), "zeros aren't the caller either");
        mutes.sentToMac(100, VOICE, VOICE.length);
        for (long now = 100; now <= 100 + DeviceMute.MAC_QUIET_MS; now += 100) {
            mutes.heardMac(now);
            mutes.follow(now);
            check(now != 100 || phone.muted.equals(BOTH), "silent once the Mac gets the caller");
        }
        check(phone.muted.equals(EnumSet.of(DeviceMute.Part.MIC)), "and back when capturing stops mid-call");
    }

    private static void triesAFailedUnmuteAgain() throws Exception {
        FakePhone phone = new FakePhone();
        PhoneMutes mutes = new PhoneMutes(phone, BOTH);
        macTalksAndListens(mutes, 0);
        mutes.follow(0);
        phone.refuses = true;
        mutes.follow(DeviceMute.MAC_QUIET_MS);
        phone.refuses = false;
        mutes.follow(DeviceMute.MAC_QUIET_MS + DeviceMute.REFRESH_MS);
        check(phone.muted.isEmpty(), "while the call goes on");

        macTalksAndListens(mutes, 60_000);
        mutes.follow(60_000);
        phone.refuses = true;
        mutes.follow(60_000 + DeviceMute.MAC_QUIET_MS);
        phone.refuses = false;
        mutes.close();
        check(phone.muted.isEmpty() && !phone.guarded, "and when it ends");
    }

    private static void needsNoGuardAfterARefusedMute() throws Exception {
        FakePhone phone = new FakePhone();
        phone.refuses = true;
        PhoneMutes mutes = new PhoneMutes(phone, BOTH);
        macTalksAndListens(mutes, 0);
        mutes.follow(0);
        mutes.close();
        check(!phone.guarded, "nothing was muted, so nothing is left to lift");
    }

    private static void macTalksAndListens(PhoneMutes mutes, long now) {
        mutes.sentToMac(now, VOICE, VOICE.length);
        mutes.heardMac(now);
    }

    private static void keepsTheGuardWhenUnmutingFails() throws Exception {
        FakePhone phone = new FakePhone();
        PhoneMutes mutes = new PhoneMutes(phone, BOTH);
        macTalksAndListens(mutes, 0);
        mutes.follow(0);
        phone.refuses = true;
        mutes.close();
        check(phone.guarded, "the guard tries again once the helper is gone");
    }

    private static void reportsAPhoneThatRefusesOnce() {
        FakePhone phone = new FakePhone();
        phone.refuses = true;
        PhoneMutes mutes = new PhoneMutes(phone, EnumSet.of(DeviceMute.Part.SOUND));
        for (long now = 0; now <= DeviceMute.REFRESH_MS; now += 100) {
            macTalksAndListens(mutes, now);
            mutes.follow(now);
        }
        check(phone.requests == 2 && phone.reports == 1, "it is asked again but reported once");
    }

    private static final class FakePhone implements PhoneMutes.Phone {
        final Set<DeviceMute.Part> muted = EnumSet.noneOf(DeviceMute.Part.class);
        boolean guarded;
        boolean refuses;
        int requests;
        int reports;

        @Override
        public void apply(DeviceMute.Part part, boolean mute) {
            requests++;
            if (refuses) {
                throw new IllegalStateException("no");
            }
            if (mute) {
                muted.add(part);
            } else {
                muted.remove(part);
            }
        }

        @Override
        public Closeable guard() {
            guarded = true;
            return () -> guarded = false;
        }

        @Override
        public void refused(DeviceMute.Part part, Exception error) {
            reports++;
        }
    }

    private static void check(boolean condition, String what) {
        if (!condition) {
            throw new AssertionError(what);
        }
    }
}
