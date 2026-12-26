//! Host battery reporting on Windows through `GetSystemPowerStatus`.

use std::io;

use async_trait::async_trait;
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

use crate::backends::battery::LOW_THRESHOLD;
use crate::error::{DesktopError, Result};
use crate::traits::{Battery, BatteryStatus};

/// `SYSTEM_POWER_STATUS::BatteryFlag` bit indicating no system battery.
const BATTERY_FLAG_NO_BATTERY: u8 = 128;
/// `SYSTEM_POWER_STATUS::BatteryFlag` bit indicating charging.
const BATTERY_FLAG_CHARGING: u8 = 8;
/// `SYSTEM_POWER_STATUS::BatteryFlag` / `BatteryLifePercent` unknown sentinel.
const BATTERY_UNKNOWN: u8 = 255;
/// `SYSTEM_POWER_STATUS::ACLineStatus` value when AC power is online.
const AC_LINE_ONLINE: u8 = 1;

/// Interpret raw `SYSTEM_POWER_STATUS` fields into a protocol [`BatteryStatus`].
#[must_use]
pub fn interpret_power_status(
    ac_line_status: u8,
    battery_flag: u8,
    battery_life_percent: u8,
) -> BatteryStatus {
    let no_battery = battery_flag == BATTERY_UNKNOWN
        || (battery_flag & BATTERY_FLAG_NO_BATTERY) != 0
        || battery_life_percent == BATTERY_UNKNOWN
        || battery_life_percent > 100;
    if no_battery {
        return BatteryStatus::default();
    }
    let charge = i32::from(battery_life_percent);
    let charging = ac_line_status == AC_LINE_ONLINE || (battery_flag & BATTERY_FLAG_CHARGING) != 0;
    let threshold = u8::from((0..=LOW_THRESHOLD).contains(&charge) && !charging);
    BatteryStatus {
        charge,
        charging,
        threshold,
    }
}

#[allow(unsafe_code)]
fn query_power_status() -> io::Result<SYSTEM_POWER_STATUS> {
    let mut status = SYSTEM_POWER_STATUS {
        ACLineStatus: 0,
        BatteryFlag: 0,
        BatteryLifePercent: 0,
        SystemStatusFlag: 0,
        BatteryLifeTime: 0,
        BatteryFullLifeTime: 0,
    };
    // SAFETY: `status` is a valid mutable `SYSTEM_POWER_STATUS` struct whose
    // pointer remains valid for the duration of the synchronous Win32 call.
    let ok = unsafe { GetSystemPowerStatus(&mut status) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(status)
}

/// Host battery reporting backed by Win32 `GetSystemPowerStatus`.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowsBattery;

impl WindowsBattery {
    /// Build a Windows battery adapter.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Whether the host currently reports a physical battery.
    #[must_use]
    pub fn has_battery() -> bool {
        query_power_status()
            .map(|status| {
                interpret_power_status(
                    status.ACLineStatus,
                    status.BatteryFlag,
                    status.BatteryLifePercent,
                )
                .charge
                    >= 0
            })
            .unwrap_or(false)
    }
}

#[async_trait]
impl Battery for WindowsBattery {
    fn try_status(&self) -> Option<Result<BatteryStatus>> {
        Some(
            query_power_status()
                .map_err(|error| DesktopError::Backend(format!("GetSystemPowerStatus: {error}")))
                .map(|status| {
                    interpret_power_status(
                        status.ACLineStatus,
                        status.BatteryFlag,
                        status.BatteryLifePercent,
                    )
                }),
        )
    }

    async fn status(&self) -> Result<BatteryStatus> {
        // `GetSystemPowerStatus` is a ~1 us non-blocking kernel-data query;
        // invoke inline instead of waking a Tokio blocking pool thread every tick.
        let status = query_power_status()
            .map_err(|error| DesktopError::Backend(format!("GetSystemPowerStatus: {error}")))?;
        Ok(interpret_power_status(
            status.ACLineStatus,
            status.BatteryFlag,
            status.BatteryLifePercent,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_battery_flag_reports_minus_one() {
        assert_eq!(
            interpret_power_status(AC_LINE_ONLINE, BATTERY_FLAG_NO_BATTERY, 255),
            BatteryStatus::default()
        );
    }

    #[test]
    fn unknown_percentage_reports_minus_one() {
        assert_eq!(
            interpret_power_status(0, 1, BATTERY_UNKNOWN),
            BatteryStatus::default()
        );
        assert_eq!(interpret_power_status(0, 1, 101), BatteryStatus::default());
    }

    #[test]
    fn low_discharging_battery_sets_threshold() {
        assert_eq!(
            interpret_power_status(0, 2, 12),
            BatteryStatus {
                charge: 12,
                charging: false,
                threshold: 1,
            }
        );
    }

    #[test]
    fn charging_suppresses_low_threshold() {
        assert_eq!(
            interpret_power_status(AC_LINE_ONLINE, BATTERY_FLAG_CHARGING, 10),
            BatteryStatus {
                charge: 10,
                charging: true,
                threshold: 0,
            }
        );
    }

    #[tokio::test]
    async fn live_power_status_query_succeeds() {
        let status = WindowsBattery::new().status().await.unwrap();
        assert!(status.charge == -1 || (0..=100).contains(&status.charge));
    }
}
