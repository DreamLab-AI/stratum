/// The whole minutes in a number of seconds.
pub fn whole_minutes(seconds: u64) -> u64 {
    seconds / 60
}

/// What the display shows: minutes until the last one, then seconds.
pub fn shown(seconds: u64) -> String {
    match whole_minutes(seconds) {
        0 => format!("{seconds} s"),
        minutes => format!("{minutes} min"),
    }
}
