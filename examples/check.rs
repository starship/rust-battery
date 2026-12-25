//! Battery sanity check: prints everything the crate reports and verifies
//! that the values are consistent. Exits with status 1 if a check fails.
//!
//! ```text
//! cargo run --example check                 # 2 readings, 1 s apart
//! cargo run --example check -- --watch 60   # 60 readings, plug/unplug the charger meanwhile
//! cargo run --example check -- --expect-none  # machine without battery (e.g. a VM)
//! ```
//!
//! On OpenBSD the readings are also cross-checked against `apm(8)`,
//! which gets its values from the kernel through a different interface.

extern crate starship_battery as battery;

use std::env;
use std::process::{self, Command};
use std::thread;
use std::time::{Duration, Instant};

use battery::units::electric_potential::volt;
use battery::units::energy::watt_hour;
use battery::units::power::watt;
use battery::units::ratio::percent;
use battery::units::thermodynamic_temperature::degree_celsius;
use battery::units::time::minute;
use battery::{Battery, Manager, State};

/// Allowed difference between our state of charge and `apm -l`, in percent points.
const APM_PERCENT_TOLERANCE: f32 = 2.0;
/// Excess of the remaining energy over the full capacity tolerated without a warning (rounding).
const ENERGY_TOLERANCE: f32 = 1.02;

#[derive(Default)]
struct Outcome {
    failures: Vec<String>,
    warnings: Vec<String>,
}

impl Outcome {
    fn fail(&mut self, msg: String) {
        println!("  FAIL: {}", msg);
        self.failures.push(msg);
    }

    fn warn(&mut self, msg: String) {
        println!("  WARN: {}", msg);
        self.warnings.push(msg);
    }
}

struct Options {
    expect_none: bool,
    rounds: u32,
}

fn usage() -> ! {
    eprintln!("Usage: check [--expect-none] [--watch N]");
    eprintln!("  --expect-none  pass only if no battery is found (machines without battery)");
    eprintln!("  --watch N      take N readings, one second apart (default: 2, minimum: 1)");
    process::exit(2);
}

fn parse_options() -> Options {
    let mut options = Options {
        expect_none: false,
        rounds: 2,
    };
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--expect-none" => options.expect_none = true,
            "--watch" => {
                options.rounds = match args.next().and_then(|n| n.parse().ok()) {
                    Some(n) if n >= 1 => n,
                    _ => usage(),
                }
            }
            _ => usage(),
        }
    }
    options
}

fn fmt_minutes(value: Option<battery::units::Time>) -> String {
    match value {
        Some(t) => format!("{:.1} min", t.get::<minute>()),
        None => "-".to_string(),
    }
}

fn report(index: usize, bat: &Battery) {
    println!("  battery #{}", index);
    println!("    state            {}", bat.state());
    println!(
        "    charge           {:.1} %",
        bat.state_of_charge().get::<percent>()
    );
    println!(
        "    health           {:.1} %",
        bat.state_of_health().get::<percent>()
    );
    println!(
        "    energy           {:.2} Wh",
        bat.energy().get::<watt_hour>()
    );
    println!(
        "    energy full      {:.2} Wh",
        bat.energy_full().get::<watt_hour>()
    );
    println!(
        "    energy design    {:.2} Wh",
        bat.energy_full_design().get::<watt_hour>()
    );
    println!(
        "    rate             {:.2} W",
        bat.energy_rate().get::<watt>()
    );
    println!("    voltage          {:.2} V", bat.voltage().get::<volt>());
    println!("    time to full     {}", fmt_minutes(bat.time_to_full()));
    println!("    time to empty    {}", fmt_minutes(bat.time_to_empty()));
    println!("    cycle count      {:?}", bat.cycle_count());
    println!(
        "    temperature      {}",
        match bat.temperature() {
            Some(t) => format!("{:.1} °C", t.get::<degree_celsius>()),
            None => "-".to_string(),
        }
    );
    println!("    vendor           {:?}", bat.vendor());
    println!("    model            {:?}", bat.model());
    println!("    serial           {:?}", bat.serial_number());
    println!("    technology       {}", bat.technology());
}

/// Consistency checks that must hold on any platform.
fn check_battery(index: usize, bat: &Battery, out: &mut Outcome) {
    let soc = bat.state_of_charge().get::<percent>();
    let soh = bat.state_of_health().get::<percent>();
    let energy = bat.energy().get::<watt_hour>();
    let energy_full = bat.energy_full().get::<watt_hour>();
    let energy_design = bat.energy_full_design().get::<watt_hour>();
    let rate = bat.energy_rate().get::<watt>();
    let voltage = bat.voltage().get::<volt>();

    // The range checks below are all false for NaN, so they would
    // let it pass: check finiteness separately.
    for (name, value, unit) in [
        ("energy", energy, "Wh"),
        ("full capacity", energy_full, "Wh"),
        ("design capacity", energy_design, "Wh"),
        ("rate", rate, "W"),
        ("voltage", voltage, "V"),
    ] {
        if !value.is_finite() {
            out.fail(format!(
                "#{}: {} {} {} is not finite",
                index, name, value, unit
            ));
        }
    }
    if !(soc.is_finite() && (0.0..=100.0).contains(&soc)) {
        out.fail(format!("#{}: charge {} % is outside 0..100", index, soc));
    }
    if !(soh.is_finite() && (0.0..=100.0).contains(&soh)) {
        out.fail(format!("#{}: health {} % is outside 0..100", index, soh));
    }
    if energy_full <= 0.0 {
        out.fail(format!(
            "#{}: full capacity {} Wh is not positive",
            index, energy_full
        ));
    }
    if energy_design <= 0.0 {
        out.fail(format!(
            "#{}: design capacity {} Wh is not positive",
            index, energy_design
        ));
    }
    if energy < 0.0 {
        out.fail(format!("#{}: energy {} Wh is negative", index, energy));
    }
    // Some drivers report more energy than the full capacity, the crate
    // tolerates it (see `time_to_full` in `src/platform/traits.rs`).
    if energy > energy_full * ENERGY_TOLERANCE {
        out.warn(format!(
            "#{}: energy {} Wh exceeds full capacity ({} Wh)",
            index, energy, energy_full
        ));
    }
    if energy_full > energy_design * 1.1 {
        out.warn(format!(
            "#{}: full capacity {} Wh exceeds design {} Wh by more than 10 %",
            index, energy_full, energy_design
        ));
    }
    if voltage <= 0.0 {
        out.fail(format!("#{}: voltage {} V is not positive", index, voltage));
    }
    if rate < 0.0 {
        out.fail(format!("#{}: rate {} W is negative", index, rate));
    }

    match bat.state() {
        State::Charging | State::Discharging if rate == 0.0 => out.warn(format!(
            "#{}: state is {} but rate is 0 W (normal for a few seconds after (un)plugging)",
            index,
            bat.state()
        )),
        State::Full if bat.time_to_full().is_some() => {
            out.fail(format!("#{}: state is full but time to full is set", index))
        }
        State::Discharging if rate > 0.0 && energy > 0.0 && bat.time_to_empty().is_none() => out
            .warn(format!(
                "#{}: discharging at {} W but no time to empty (more than 10 days?)",
                index, rate
            )),
        State::Unknown => out.warn(format!("#{}: state is unknown", index)),
        _ => {}
    }
}

/// Cross-check against `apm(8)`: state of charge and AC adapter state.
fn check_against_apm(bat: &Battery, out: &mut Outcome) {
    let apm = |flag: &str| -> Option<i64> {
        let output = Command::new("apm").arg(flag).output().ok()?;
        if !output.status.success() {
            return None;
        }
        String::from_utf8_lossy(&output.stdout).trim().parse().ok()
    };

    match apm("-l") {
        // 255: unknown
        Some(apm_percent) if (0..=100).contains(&apm_percent) => {
            let soc = bat.state_of_charge().get::<percent>();
            println!("  apm: {} % remaining", apm_percent);
            if (soc - apm_percent as f32).abs() > APM_PERCENT_TOLERANCE {
                out.fail(format!(
                    "charge {:.1} % differs from apm -l ({} %) by more than {} points",
                    soc, apm_percent, APM_PERCENT_TOLERANCE
                ));
            }
        }
        _ => out.warn("apm -l not available or unknown, charge not cross-checked".to_string()),
    }

    // apm -a: 0 = disconnected, 1 = connected, 2 = backup power, 255 = unknown
    match apm("-a") {
        Some(ac @ (0 | 1)) => {
            println!(
                "  apm: AC adapter {}",
                if ac == 1 {
                    "connected"
                } else {
                    "not connected"
                }
            );
            match (ac, bat.state()) {
                // Possible with an underpowered charger, a firmware forced
                // discharge, or right after plugging in: not a contradiction.
                (1, State::Discharging) => {
                    out.warn("discharging while apm reports AC connected".to_string())
                }
                (0, State::Charging) => {
                    out.fail("charging while apm reports AC not connected".to_string())
                }
                _ => {}
            }
        }
        _ => out.warn("apm -a not available or unknown, AC state not cross-checked".to_string()),
    }
}

fn main() {
    let options = parse_options();
    let mut out = Outcome::default();
    let start = Instant::now();

    let manager = match Manager::new() {
        Ok(manager) => manager,
        Err(e) => {
            println!("FAIL: cannot create battery manager: {}", e);
            process::exit(1);
        }
    };

    let mut batteries = Vec::new();
    // All enumerated batteries, including the ones that failed to read.
    let mut enumerated = 0;
    match manager.batteries() {
        Ok(iter) => {
            for (index, bat) in iter.enumerate() {
                enumerated += 1;
                match bat {
                    Ok(bat) => batteries.push(bat),
                    Err(e) => out.fail(format!("cannot read battery #{}: {}", index, e)),
                }
            }
        }
        Err(e) => out.fail(format!("cannot list batteries: {}", e)),
    }

    println!("{} battery(ies) found", batteries.len());

    if options.expect_none {
        if !batteries.is_empty() {
            out.fail(format!(
                "--expect-none given, but {} battery(ies) found",
                batteries.len()
            ));
        }
    } else if batteries.is_empty() && out.failures.is_empty() {
        out.fail("no battery found (use --expect-none on machines without one)".to_string());
    } else {
        for round in 0..options.rounds {
            if round > 0 {
                thread::sleep(Duration::from_secs(1));
            }
            println!(
                "== reading {}/{} at +{:.1} s",
                round + 1,
                options.rounds,
                start.elapsed().as_secs_f32()
            );
            for (index, bat) in batteries.iter_mut().enumerate() {
                if round > 0 {
                    if let Err(e) = manager.refresh(bat) {
                        out.fail(format!("cannot refresh battery #{}: {}", index, e));
                        continue;
                    }
                }
                report(index, bat);
                check_battery(index, bat, &mut out);
            }
            // apm reports the combined state of all batteries, so only
            // cross-check when there is exactly one, counting the ones
            // that failed to read.
            if cfg!(target_os = "openbsd") && enumerated == 1 && batteries.len() == 1 {
                check_against_apm(&batteries[0], &mut out);
            }
        }
    }

    println!();
    if out.failures.is_empty() {
        println!("PASS ({} warning(s))", out.warnings.len());
    } else {
        println!(
            "FAIL: {} failure(s), {} warning(s)",
            out.failures.len(),
            out.warnings.len()
        );
        for failure in &out.failures {
            println!("  - {}", failure);
        }
        process::exit(1);
    }
}
