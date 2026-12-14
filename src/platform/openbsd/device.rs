use std::fmt;

use libc::c_int;

use crate::platform::traits::BatteryDevice;
use crate::units::{ElectricPotential, Energy, Power, ThermodynamicTemperature};
use crate::{Error, Result, State, Technology};

use super::sensors::{Kind, Reading, SensorDevice};

// Sensor descriptions set by OpenBSD `acpibat(4)` (sys/dev/acpi/acpibat.c).
const DESC_DESIGN_VOLTAGE: &str = "voltage";
const DESC_VOLTAGE: &str = "current voltage";
const DESC_RATE: &str = "rate";
const DESC_LAST_FULL_CAPACITY: &str = "last full capacity";
const DESC_REMAINING_CAPACITY: &str = "remaining capacity";
const DESC_DESIGN_CAPACITY: &str = "design capacity";
const DESC_DISCHARGE_CYCLES: &str = "discharge cycles";
// The state sensor's description changes with the state
// ("battery full", "battery discharging", ...), only the prefix is stable.
const DESC_STATE_PREFIX: &str = "battery ";

// Battery state bits as reported by the ACPI `_BST` method,
// which `acpibat(4)` exposes as the state sensor value.
const ACPI_BST_DISCHARGING: i64 = 0x1;
const ACPI_BST_CHARGING: i64 = 0x2;
const ACPI_BST_CRITICAL: i64 = 0x4;

/// Battery values computed from the `acpibat(4)` sensors.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Values {
    energy: Energy,
    energy_full: Energy,
    energy_full_design: Energy,
    energy_rate: Power,
    voltage: ElectricPotential,
    state: State,
    cycle_count: Option<u32>,
}

impl Values {
    /// Computes the battery values from the sensor readings.
    ///
    /// Returns `Ok(None)` if the readings do not describe a usable battery,
    /// e.g. an empty battery bay, where `acpibat(4)` marks the sensors invalid.
    pub(crate) fn from_readings(readings: &[Reading]) -> Result<Option<Values>> {
        let find = |kind: Kind, desc: &str| -> Option<i64> {
            readings
                .iter()
                .find(|r| r.kind == kind && r.desc == desc)
                .map(|r| r.value)
        };

        let design_voltage = find(Kind::VoltsDc, DESC_DESIGN_VOLTAGE).map(|v| microvolt!(v));

        // Capacities are either in µWh, or in µAh and then converted
        // with the design voltage, as `apm(4)`/`acpibat(4)` do.
        let capacity = |desc: &str| -> Result<Option<Energy>> {
            if let Some(v) = find(Kind::WattHour, desc) {
                return Ok(Some(microwatt_hour!(v)));
            }
            match (find(Kind::AmpHour, desc), design_voltage) {
                (Some(v), Some(dv)) => Ok(Some(microampere_hour!(v) * dv)),
                (Some(_), None) => Err(Error::invalid_data(
                    "Battery capacity in Ah without design voltage",
                )),
                (None, _) => Ok(None),
            }
        };

        let (energy, energy_full) = match (
            capacity(DESC_REMAINING_CAPACITY)?,
            capacity(DESC_LAST_FULL_CAPACITY)?,
        ) {
            (Some(energy), Some(energy_full)) => (energy, energy_full),
            _ => return Ok(None),
        };
        let energy_full_design = capacity(DESC_DESIGN_CAPACITY)?.unwrap_or(energy_full);

        let energy_rate = match (find(Kind::Watts, DESC_RATE), find(Kind::Amps, DESC_RATE)) {
            (Some(v), _) => microwatt!(v.abs()),
            (None, Some(v)) => match design_voltage {
                Some(dv) => microampere!(v.abs()) * dv,
                None => {
                    return Err(Error::invalid_data(
                        "Battery rate in A without design voltage",
                    ))
                }
            },
            (None, None) => microwatt!(0),
        };

        let voltage = find(Kind::VoltsDc, DESC_VOLTAGE)
            .map(|v| microvolt!(v))
            .or(design_voltage)
            .unwrap_or_else(|| microvolt!(0));

        let state_bits = readings
            .iter()
            .find(|r| r.kind == Kind::Integer && r.desc.starts_with(DESC_STATE_PREFIX))
            .map(|r| r.value);

        let state = match state_bits {
            Some(bits) if bits & ACPI_BST_CHARGING != 0 => State::Charging,
            // A critical battery that is not charging is discharging,
            // as in the FreeBSD ACPI backend.
            Some(bits) if bits & (ACPI_BST_DISCHARGING | ACPI_BST_CRITICAL) != 0 => {
                if energy == microwatt_hour!(0) {
                    State::Empty
                } else {
                    State::Discharging
                }
            }
            // Neither charging nor discharging. Check for empty first,
            // so a battery reporting zero capacities is not seen as full.
            _ if energy == microwatt_hour!(0) => State::Empty,
            _ if energy >= energy_full => State::Full,
            // Idle below full capacity, e.g. a charge limit set in firmware.
            Some(_) => State::Paused,
            None => State::Unknown,
        };

        // Treat zero cycles as "not available", as the Linux backend does:
        // many batteries report 0 instead of not supporting the value.
        let cycle_count = find(Kind::Integer, DESC_DISCHARGE_CYCLES)
            .filter(|&v| v > 0)
            .and_then(|v| u32::try_from(v).ok());

        Ok(Some(Values {
            energy,
            energy_full,
            energy_full_design,
            energy_rate,
            voltage,
            state,
            cycle_count,
        }))
    }
}

#[derive(Default)]
pub struct SensorsDevice {
    num: c_int,
    name: String,
    values: Values,
}

impl SensorsDevice {
    /// Creates a device from a sensor device, `Ok(None)` if no battery is present.
    pub fn new(device: SensorDevice) -> Result<Option<SensorsDevice>> {
        Ok(
            Values::from_readings(&device.readings)?.map(|values| SensorsDevice {
                num: device.num,
                name: device.name,
                values,
            }),
        )
    }

    pub fn num(&self) -> c_int {
        self.num
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn refresh(&mut self, device: SensorDevice) -> Result<()> {
        match Values::from_readings(&device.readings)? {
            Some(values) => {
                self.values = values;
                Ok(())
            }
            None => Err(Error::not_found("Battery is no longer present")),
        }
    }
}

// Not provided by the OpenBSD sensors: temperature, vendor, model,
// serial number and technology. `acpibat(4)` prints the latter four in
// dmesg only.
impl BatteryDevice for SensorsDevice {
    fn energy(&self) -> Energy {
        self.values.energy
    }

    fn energy_full(&self) -> Energy {
        self.values.energy_full
    }

    fn energy_full_design(&self) -> Energy {
        self.values.energy_full_design
    }

    fn energy_rate(&self) -> Power {
        self.values.energy_rate
    }

    fn state(&self) -> State {
        self.values.state
    }

    fn voltage(&self) -> ElectricPotential {
        self.values.voltage
    }

    fn temperature(&self) -> Option<ThermodynamicTemperature> {
        None
    }

    fn vendor(&self) -> Option<&str> {
        None
    }

    fn model(&self) -> Option<&str> {
        None
    }

    fn serial_number(&self) -> Option<&str> {
        None
    }

    fn technology(&self) -> Technology {
        Technology::Unknown
    }

    fn cycle_count(&self) -> Option<u32> {
        self.values.cycle_count
    }
}

impl fmt::Debug for SensorsDevice {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("SensorsDevice")
            .field("num", &self.num)
            .field("name", &self.name)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::electric_potential::volt;
    use crate::units::energy::watt_hour;
    use crate::units::power::watt;

    fn r(kind: Kind, desc: &str, value: i64) -> Reading {
        Reading {
            kind,
            desc: desc.to_string(),
            value,
        }
    }

    fn close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-3,
            "expected {}, got {}",
            expected,
            actual
        );
    }

    /// Lenovo Y50-70, OpenBSD 8.0, on AC, fully charged.
    fn y50_on_ac() -> Vec<Reading> {
        vec![
            r(Kind::VoltsDc, "voltage", 7_400_000),
            r(Kind::VoltsDc, "current voltage", 8_120_000),
            r(Kind::Watts, "rate", 0),
            r(Kind::WattHour, "last full capacity", 34_740_000),
            r(Kind::WattHour, "warning capacity", 3_470_000),
            r(Kind::WattHour, "low capacity", 1_040_000),
            r(Kind::WattHour, "remaining capacity", 34_740_000),
            r(Kind::WattHour, "design capacity", 54_760_000),
            r(Kind::Integer, "battery full", 0),
            r(Kind::Integer, "discharge cycles", 0),
        ]
    }

    /// Same laptop, on battery.
    fn y50_discharging() -> Vec<Reading> {
        vec![
            r(Kind::VoltsDc, "voltage", 7_400_000),
            r(Kind::VoltsDc, "current voltage", 7_640_000),
            r(Kind::Watts, "rate", 37_100_000),
            r(Kind::WattHour, "last full capacity", 34_740_000),
            r(Kind::WattHour, "warning capacity", 3_470_000),
            r(Kind::WattHour, "low capacity", 1_040_000),
            r(Kind::WattHour, "remaining capacity", 33_850_000),
            r(Kind::WattHour, "design capacity", 54_760_000),
            r(Kind::Integer, "battery discharging", 1),
            r(Kind::Integer, "discharge cycles", 0),
        ]
    }

    fn with_state(mut readings: Vec<Reading>, desc: &str, bits: i64) -> Vec<Reading> {
        for reading in readings.iter_mut() {
            if reading.kind == Kind::Integer && reading.desc.starts_with(DESC_STATE_PREFIX) {
                reading.desc = desc.to_string();
                reading.value = bits;
            }
        }
        readings
    }

    #[test]
    fn y50_on_ac_is_full() {
        let v = Values::from_readings(&y50_on_ac()).unwrap().unwrap();
        assert_eq!(v.state, State::Full);
        close(v.energy.get::<watt_hour>(), 34.74);
        close(v.energy_full.get::<watt_hour>(), 34.74);
        close(v.energy_full_design.get::<watt_hour>(), 54.76);
        close(v.energy_rate.get::<watt>(), 0.0);
        close(v.voltage.get::<volt>(), 8.12);
        assert_eq!(v.cycle_count, None);
    }

    #[test]
    fn y50_discharging_is_discharging() {
        let v = Values::from_readings(&y50_discharging()).unwrap().unwrap();
        assert_eq!(v.state, State::Discharging);
        close(v.energy.get::<watt_hour>(), 33.85);
        close(v.energy_rate.get::<watt>(), 37.10);
        close(v.voltage.get::<volt>(), 7.64);
    }

    // Charging bit as per ACPI `_BST`; not yet confirmed with a real sample.
    #[test]
    fn charging_bit_is_charging() {
        let readings = with_state(y50_discharging(), "battery charging", 2);
        let v = Values::from_readings(&readings).unwrap().unwrap();
        assert_eq!(v.state, State::Charging);
    }

    #[test]
    fn critical_and_discharging_is_discharging() {
        let readings = with_state(y50_discharging(), "battery critical", 5);
        let v = Values::from_readings(&readings).unwrap().unwrap();
        assert_eq!(v.state, State::Discharging);
    }

    #[test]
    fn critical_only_is_discharging() {
        let readings = with_state(y50_discharging(), "battery critical", 4);
        let v = Values::from_readings(&readings).unwrap().unwrap();
        assert_eq!(v.state, State::Discharging);
    }

    #[test]
    fn critical_and_charging_is_charging() {
        let readings = with_state(y50_discharging(), "battery charging", 6);
        let v = Values::from_readings(&readings).unwrap().unwrap();
        assert_eq!(v.state, State::Charging);
    }

    #[test]
    fn idle_below_full_is_paused() {
        let readings = with_state(y50_discharging(), "battery idle", 0);
        let v = Values::from_readings(&readings).unwrap().unwrap();
        assert_eq!(v.state, State::Paused);
    }

    #[test]
    fn idle_with_zero_capacities_is_empty() {
        let mut readings = with_state(y50_on_ac(), "battery idle", 0);
        for reading in readings.iter_mut() {
            if reading.desc == DESC_REMAINING_CAPACITY || reading.desc == DESC_LAST_FULL_CAPACITY {
                reading.value = 0;
            }
        }
        let v = Values::from_readings(&readings).unwrap().unwrap();
        assert_eq!(v.state, State::Empty);
    }

    #[test]
    fn no_state_sensor_below_full_is_unknown() {
        let readings: Vec<Reading> = y50_discharging()
            .into_iter()
            .filter(|r| !r.desc.starts_with(DESC_STATE_PREFIX))
            .collect();
        let v = Values::from_readings(&readings).unwrap().unwrap();
        assert_eq!(v.state, State::Unknown);
    }

    #[test]
    fn nonzero_cycles_are_reported() {
        let mut readings = y50_on_ac();
        for reading in readings.iter_mut() {
            if reading.desc == DESC_DISCHARGE_CYCLES {
                reading.value = 312;
            }
        }
        let v = Values::from_readings(&readings).unwrap().unwrap();
        assert_eq!(v.cycle_count, Some(312));
    }

    #[test]
    fn amphour_battery_is_converted_with_design_voltage() {
        let readings = vec![
            r(Kind::VoltsDc, "voltage", 11_100_000),
            r(Kind::VoltsDc, "current voltage", 12_000_000),
            r(Kind::Amps, "rate", 1_000_000),
            r(Kind::AmpHour, "last full capacity", 4_000_000),
            r(Kind::AmpHour, "remaining capacity", 2_000_000),
            r(Kind::AmpHour, "design capacity", 5_000_000),
            r(Kind::Integer, "battery discharging", 1),
        ];
        let v = Values::from_readings(&readings).unwrap().unwrap();
        close(v.energy.get::<watt_hour>(), 2.0 * 11.1);
        close(v.energy_full.get::<watt_hour>(), 4.0 * 11.1);
        close(v.energy_full_design.get::<watt_hour>(), 5.0 * 11.1);
        close(v.energy_rate.get::<watt>(), 11.1);
        assert_eq!(v.state, State::Discharging);
    }

    #[test]
    fn amphour_without_design_voltage_is_an_error() {
        let readings = vec![
            r(Kind::AmpHour, "last full capacity", 4_000_000),
            r(Kind::AmpHour, "remaining capacity", 2_000_000),
        ];
        assert!(Values::from_readings(&readings).is_err());
    }

    // An empty battery bay: acpibat(4) marks the capacity sensors invalid,
    // so they are filtered out before reaching this code.
    #[test]
    fn missing_capacities_mean_no_battery() {
        let readings = vec![r(Kind::VoltsDc, "voltage", 7_400_000)];
        assert_eq!(Values::from_readings(&readings).unwrap(), None);
    }
}
