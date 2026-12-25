package dev.abin.phonebridge;

import android.app.Application;
import android.content.AttributionSource;
import android.content.Context;
import android.content.ContextWrapper;
import android.content.pm.ApplicationInfo;
import android.os.Looper;
import android.os.Process;

import java.lang.reflect.Constructor;
import java.lang.reflect.Field;
import java.lang.reflect.Method;

/**
 * Gives a bare app_process the bits of an Android app that framework code
 * expects: a current ActivityThread, a bound package and an Application.
 * vivo's media framework, for one, asks the current Application for its
 * PackageManager whenever a player starts or stops. scrcpy's server does the
 * same set-up for the same reason.
 */
final class ShellRuntime {
    static final String PACKAGE_NAME = "com.android.shell";

    private static Context context;

    private ShellRuntime() {
    }

    static synchronized Context install() throws Exception {
        if (context != null) {
            return context;
        }
        if (Looper.getMainLooper() == null) {
            Looper.prepareMainLooper();
        }
        Class<?> activityThreadClass = Class.forName("android.app.ActivityThread");
        Constructor<?> constructor = activityThreadClass.getDeclaredConstructor();
        constructor.setAccessible(true);
        Object activityThread = constructor.newInstance();
        setField(activityThreadClass, null, "sCurrentActivityThread", activityThread);
        setField(activityThreadClass, activityThread, "mSystemThread", true);
        fillConfigurationController(activityThreadClass, activityThread);
        bindShellPackage(activityThreadClass, activityThread);
        initializeMainlineModules(activityThreadClass);

        Context systemContext = (Context) activityThreadClass.getDeclaredMethod("getSystemContext")
                .invoke(activityThread);
        context = new ShellContext(systemContext);
        Application application = new Application();
        setField(ContextWrapper.class, application, "mBase", context);
        setField(activityThreadClass, activityThread, "mInitialApplication", application);
        return context;
    }

    /**
     * Samsung's display code reads the current ActivityThread's configuration
     * while the system context is being created, and fails when there is none.
     */
    private static void fillConfigurationController(Class<?> activityThreadClass, Object activityThread) {
        try {
            Constructor<?> constructor = Class.forName("android.app.ConfigurationController")
                    .getDeclaredConstructor(Class.forName("android.app.ActivityThreadInternal"));
            constructor.setAccessible(true);
            setField(activityThreadClass, activityThread, "mConfigurationController",
                    constructor.newInstance(activityThread));
        } catch (Exception unavailable) {
            System.out.println("NOTE configuration not set up: " + unavailable);
        }
    }

    /**
     * A system service manager bound to the shell package. getSystemService
     * would return one bound to the system context, whose package ("android")
     * doesn't match this process's uid, so services refuse its requests, some
     * of them silently.
     */
    static <T> T manager(Class<T> type) throws Exception {
        Context shell = install();
        return type.getConstructor(Context.class).newInstance(shell);
    }

    /**
     * Connects framework modules such as telephony to their system services,
     * as app start-up does; TelephonyManager fails without it.
     */
    private static void initializeMainlineModules(Class<?> activityThreadClass) {
        try {
            Method initialize = activityThreadClass.getDeclaredMethod("initializeMainlineModules");
            initialize.setAccessible(true);
            initialize.invoke(null);
        } catch (Exception unavailable) {
            // Call audio works without it; only call reports need telephony.
            System.out.println("NOTE framework modules not set up: " + unavailable);
        }
    }

    private static void bindShellPackage(Class<?> activityThreadClass, Object activityThread) throws Exception {
        Class<?> bindDataClass = Class.forName("android.app.ActivityThread$AppBindData");
        Constructor<?> constructor = bindDataClass.getDeclaredConstructor();
        constructor.setAccessible(true);
        Object bindData = constructor.newInstance();
        ApplicationInfo info = new ApplicationInfo();
        info.packageName = PACKAGE_NAME;
        setField(bindDataClass, bindData, "appInfo", info);
        setField(activityThreadClass, activityThread, "mBoundApplication", bindData);
    }

    private static void setField(Class<?> owner, Object target, String name, Object value) throws Exception {
        Field field = owner.getDeclaredField(name);
        field.setAccessible(true);
        field.set(target, value);
    }

    /** The system context, presented as the shell package that app_process runs as. */
    private static final class ShellContext extends ContextWrapper {
        ShellContext(Context base) {
            super(base);
        }

        @Override
        public String getPackageName() {
            return PACKAGE_NAME;
        }

        @Override
        public String getOpPackageName() {
            return PACKAGE_NAME;
        }

        @Override
        public AttributionSource getAttributionSource() {
            return new AttributionSource.Builder(Process.myUid()).setPackageName(PACKAGE_NAME).build();
        }

        @Override
        public Context getApplicationContext() {
            return this;
        }
    }
}
