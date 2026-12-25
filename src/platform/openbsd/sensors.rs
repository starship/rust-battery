//! Access to the OpenBSD sensors framework through `sysctl(2)`.
//!
//! Batteries are exposed by the `acpibat(4)` driver as a sensor device
//! (`hw.sensors.acpibatN`), each value being a separate sensor identified by
//! its type, its index within that type and a human readable description:
//!
//! ```text
//! hw.sensors.acpibat0.volt0=7.40 VDC (voltage)
//! hw.sensors.acpibat0.volt1=7.64 VDC (current voltage)
//! hw.sensors.acpibat0.power0=37.10 W (rate)
//! hw.sensors.acpibat0.watthour0=34.74 Wh (last full capacity)
//! hw.sensors.acpibat0.watthour1=3.47 Wh (warning capacity)
//! hw.sensors.acpibat0.watthour2=1.04 Wh (low capacity)
//! hw.sensors.acpibat0.watthour3=33.85 Wh (remaining capacity), OK
//! hw.sensors.acpibat0.watthour4=54.76 Wh (design capacity)
//! hw.sensors.acpibat0.raw0=1 (battery discharging), OK
//! hw.sensors.acpibat0.raw1=0 (discharge cycles)
//! ```
//!
//! Depending on the battery, capacities may be reported in `amphour` and the
//! rate in `current` instead, so sensors are looked up by description, not
//! by their index.
//!
//! See `sysctl(2)` (`HW_SENSORS`) and `/usr/include/sys/sensors.h`.

use std::io;
use std::mem::{self, MaybeUninit};
use std::ptr;

use libc::{c_int, c_uint, c_void};

/// Upper bound for the sensor device scan, a safety net only:
/// the kernel reports the end of the list with `ENOENT`.
const MAX_SENSOR_DEVICES: c_int = 1024;

/// Name prefix of the sensor devices provided by the ACPI battery driver.
const BATTERY_DEVICE_PREFIX: &str = "acpibat";

/// Sensor kinds used by `acpibat(4)`, decoupled from `libc` so the
/// battery logic can be unit tested with plain values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Voltage, in µV DC.
    VoltsDc,
    /// Power, in µW.
    Watts,
    /// Current, in µA.
    Amps,
    /// Capacity, in µWh.
    WattHour,
    /// Capacity, in µAh.
    AmpHour,
    /// Generic integer value.
    Integer,
}

impl Kind {
    const ALL: [Kind; 6] = [
        Kind::VoltsDc,
        Kind::Watts,
        Kind::Amps,
        Kind::WattHour,
        Kind::AmpHour,
        Kind::Integer,
    ];

    fn sensor_type(self) -> libc::sensor_type {
        match self {
            Kind::VoltsDc => libc::SENSOR_VOLTS_DC,
            Kind::Watts => libc::SENSOR_WATTS,
            Kind::Amps => libc::SENSOR_AMPS,
            Kind::WattHour => libc::SENSOR_WATTHOUR,
            Kind::AmpHour => libc::SENSOR_AMPHOUR,
            Kind::Integer => libc::SENSOR_INTEGER,
        }
    }
}

/// A single valid sensor value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reading {
    pub kind: Kind,
    pub desc: String,
    pub value: i64,
}

/// A sensor device with its valid readings.
#[derive(Debug, Clone)]
pub struct SensorDevice {
    /// Sensor device number, the third `sysctl` MIB component.
    pub num: c_int,
    /// Device name, e.g. `acpibat0`.
    pub name: String,
    pub readings: Vec<Reading>,
}

/// Returns all battery sensor devices with their current readings.
pub fn battery_devices() -> io::Result<Vec<SensorDevice>> {
    let mut devices = Vec::new();

    for num in 0..MAX_SENSOR_DEVICES {
        let sensordev = match read_sensordev(num) {
            Ok(sensordev) => sensordev,
            // Gap in the device numbering (device detached), keep scanning.
            Err(e) if e.raw_os_error() == Some(libc::ENXIO) => continue,
            // No more sensor devices.
            Err(e) if e.raw_os_error() == Some(libc::ENOENT) => break,
            Err(e) => return Err(e),
        };

        if c_chars_to_string(&sensordev.xname).starts_with(BATTERY_DEVICE_PREFIX) {
            devices.push(read_device(num, &sensordev)?);
        }
    }

    Ok(devices)
}

/// Re-reads the sensor device `num`, which must still be named `name`.
pub fn battery_device(num: c_int, name: &str) -> io::Result<SensorDevice> {
    let sensordev = read_sensordev(num)?;
    if c_chars_to_string(&sensordev.xname) != name {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("sensor device {} is no longer {}", num, name),
        ));
    }

    read_device(num, &sensordev)
}

fn read_device(num: c_int, sensordev: &libc::sensordev) -> io::Result<SensorDevice> {
    let mut readings = Vec::new();

    for kind in Kind::ALL {
        let sensor_type = kind.sensor_type();
        let count = sensordev.maxnumt[sensor_type as usize];

        for numt in 0..count {
            let sensor = match read_sensor(num, sensor_type as c_int, numt) {
                Ok(sensor) => sensor,
                Err(e) if matches!(e.raw_os_error(), Some(libc::ENOENT) | Some(libc::ENXIO)) => {
                    continue
                }
                Err(e) => return Err(e),
            };

            if sensor.flags & (libc::SENSOR_FINVALID | libc::SENSOR_FUNKNOWN) != 0 {
                continue;
            }

            readings.push(Reading {
                kind,
                desc: c_chars_to_string(&sensor.desc),
                value: sensor.value,
            });
        }
    }

    Ok(SensorDevice {
        num,
        name: c_chars_to_string(&sensordev.xname),
        readings,
    })
}

fn read_sensordev(num: c_int) -> io::Result<libc::sensordev> {
    sysctl_struct(&[libc::CTL_HW, libc::HW_SENSORS, num])
}

fn read_sensor(num: c_int, sensor_type: c_int, numt: c_int) -> io::Result<libc::sensor> {
    sysctl_struct(&[libc::CTL_HW, libc::HW_SENSORS, num, sensor_type, numt])
}

/// Reads a fixed-size structure through `sysctl(2)`.
///
/// `T` must be a plain C structure (`libc::sensor`, `libc::sensordev`),
/// valid for any bit pattern the kernel writes.
fn sysctl_struct<T>(mib: &[c_int]) -> io::Result<T> {
    let mut value = MaybeUninit::<T>::zeroed();
    let mut len = mem::size_of::<T>();

    // SAFETY: `mib` is a valid MIB of `mib.len()` elements, `value` is a
    // zeroed buffer of `len` bytes, and no new value is being set.
    let rc = unsafe {
        libc::sysctl(
            mib.as_ptr(),
            mib.len() as c_uint,
            value.as_mut_ptr() as *mut c_void,
            &mut len,
            ptr::null_mut(),
            0,
        )
    };
    if rc == -1 {
        return Err(io::Error::last_os_error());
    }
    if len != mem::size_of::<T>() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "sysctl returned {} bytes, expected {}",
                len,
                mem::size_of::<T>()
            ),
        ));
    }

    // SAFETY: the buffer was zero-initialised and the kernel filled it
    // completely with a `T` (length checked above).
    Ok(unsafe { value.assume_init() })
}

/// Converts a fixed-size, NUL-padded C character array into a `String`.
fn c_chars_to_string(chars: &[libc::c_char]) -> String {
    let bytes: Vec<u8> = chars
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();

    String::from_utf8_lossy(&bytes).into_owned()
}
