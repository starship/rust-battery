use crate::platform::traits::BatteryManager;
use crate::{Error, Result};

use super::sensors::battery_device;
use super::{SensorsDevice, SensorsIterator};

#[derive(Debug)]
pub struct SensorsManager;

impl BatteryManager for SensorsManager {
    type Iterator = SensorsIterator;

    fn new() -> Result<Self> {
        Ok(Self {})
    }

    fn refresh(&self, device: &mut SensorsDevice) -> Result<()> {
        let sensors = battery_device(device.num(), device.name()).map_err(|e| {
            // A detached sensor device is reported with `ENXIO`, which
            // `std` does not map to `NotFound`; report it like the other
            // backends report a missing battery.
            if e.raw_os_error() == Some(libc::ENXIO) {
                Error::not_found("Battery is no longer present")
            } else {
                Error::from(e)
            }
        })?;

        device.refresh(sensors)
    }
}
