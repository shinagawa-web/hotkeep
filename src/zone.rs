use std::sync::Mutex;

use crate::bulk;
use crate::measures::hold;

pub const SETTING: &str = "availability-zone";

static ZONE: Mutex<Vec<u8>> = Mutex::new(Vec::new());

pub fn change(zone: &[u8]) {
    *hold(&ZONE) = zone.to_vec();
}

pub fn show() -> String {
    String::from_utf8_lossy(&hold(&ZONE)).into()
}

pub fn describe() -> Vec<u8> {
    let zone = hold(&ZONE).clone();
    let mut field = Vec::new();
    if !zone.is_empty() {
        bulk(b"availability_zone", &mut field);
        bulk(&zone, &mut field);
    }
    field
}
