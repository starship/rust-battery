use std::io;
use std::sync::Arc;

use super::traits::{BatteryDevice, BatteryIterator, BatteryManager};
use crate::units::{ElectricPotential, Energy, Power, ThermodynamicTemperature};
use crate::{Result, State, Technology};

// Unsupported platforms cannot construct a manager or discover a device.
#[derive(Debug)]
pub struct NoopManager(!);

impl BatteryManager for NoopManager {
    type Iterator = NoopIterator;

    fn new() -> Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Battery information is unavailable on this platform",
        )
        .into())
    }

    fn refresh(&self, _battery: &mut NoopDevice) -> Result<()> {
        self.0
    }
}

#[derive(Debug)]
pub struct NoopIterator(!);

impl BatteryIterator for NoopIterator {
    type Manager = NoopManager;
    type Device = NoopDevice;

    fn new(manager: Arc<NoopManager>) -> Result<Self> {
        manager.0
    }
}

impl Iterator for NoopIterator {
    type Item = Result<NoopDevice>;

    fn next(&mut self) -> Option<Self::Item> {
        self.0
    }
}

#[derive(Debug)]
pub struct NoopDevice(!);

macro_rules! device_getters {
    ($($name:ident -> $output:ty),+ $(,)?) => {
        $(
            fn $name(&self) -> $output {
                self.0
            }
        )+
    };
}

impl BatteryDevice for NoopDevice {
    device_getters! {
        energy -> Energy,
        energy_full -> Energy,
        energy_full_design -> Energy,
        energy_rate -> Power,
        state -> State,
        voltage -> ElectricPotential,
        temperature -> Option<ThermodynamicTemperature>,
        vendor -> Option<&str>,
        model -> Option<&str>,
        serial_number -> Option<&str>,
        technology -> Technology,
        cycle_count -> Option<u32>,
    }
}

#[test]
fn manager_reports_unsupported_platform() {
    use std::error::Error;

    let error = crate::Manager::new().unwrap_err();
    let source = error.source().unwrap().downcast_ref::<io::Error>().unwrap();
    assert_eq!(source.kind(), io::ErrorKind::Unsupported);
}
