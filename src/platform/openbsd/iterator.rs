use std::fmt;
use std::sync::Arc;
use std::vec;

use crate::platform::traits::BatteryIterator;
use crate::Result;

use super::sensors::{battery_devices, SensorDevice};
use super::{SensorsDevice, SensorsManager};

pub struct SensorsIterator {
    #[allow(dead_code)]
    manager: Arc<SensorsManager>,
    devices: vec::IntoIter<SensorDevice>,
}

impl Iterator for SensorsIterator {
    type Item = Result<SensorsDevice>;

    fn next(&mut self) -> Option<Self::Item> {
        for device in &mut self.devices {
            match SensorsDevice::new(device) {
                Ok(Some(battery)) => return Some(Ok(battery)),
                // Battery driver attached, but no battery present.
                Ok(None) => continue,
                Err(e) => return Some(Err(e)),
            }
        }

        None
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (0, Some(self.devices.len()))
    }
}

impl BatteryIterator for SensorsIterator {
    type Manager = SensorsManager;
    type Device = SensorsDevice;

    fn new(manager: Arc<Self::Manager>) -> Result<Self> {
        Ok(Self {
            manager,
            devices: battery_devices()?.into_iter(),
        })
    }
}

impl fmt::Debug for SensorsIterator {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("SensorsIterator")
            .field("manager", &self.manager)
            .field("remaining", &self.devices.len())
            .finish()
    }
}
