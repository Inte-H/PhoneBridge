package dev.abin.phonebridge.companion;

/** What stands between the phone and Wireless debugging being on. */
enum Status {
    SWITCHED_OFF,
    NEEDS_PERMISSION,
    NEEDS_DEVELOPER_OPTIONS,
    /** Nothing in the way: it can be turned on once the phone is on Wi-Fi. */
    READY,
    ON;

    static Status of(boolean wanted, boolean permitted, boolean developerOptions, boolean on) {
        if (!wanted) return SWITCHED_OFF;
        if (!permitted) return NEEDS_PERMISSION;
        if (!developerOptions) return NEEDS_DEVELOPER_OPTIONS;
        return on ? ON : READY;
    }
}
