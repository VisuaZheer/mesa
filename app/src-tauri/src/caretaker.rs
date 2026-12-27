//! Starts indexing when nobody is using the computer, and holds it back again as soon as somebody does.

use std::{
    sync::Weak,
    thread,
    time::{Duration, Instant},
};

use crate::index::{Shared, Starts};

const UNUSED_FOR: Duration = Duration::from_secs(5 * 60);
const LOOK_EVERY: Duration = Duration::from_secs(5);
const LOOK_EVERY_RUNNING: Duration = Duration::from_secs(1);
const LOADS_EVERY: Duration = Duration::from_secs(5);
/// Loads jump about, so it takes this many in a row to start or to stop because of them.
const IN_A_ROW: u32 = 2;
const GIB: u64 = 1 << 30;

/// What else is going on, as shares of the whole from 0 to 1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Loads {
    pub others_processor: f64,
    pub graphics: Option<(f64, f64)>,
    pub free_memory: u64,
    pub on_battery: bool,
}

impl Loads {
    /// Indexing itself needs little of the processor, so that may be half in use. The graphics card may not.
    fn leave_room(&self, running: bool) -> bool {
        let (processor, graphics, memory) = if running { (0.7, 0.3, 2 * GIB) } else { (0.5, 0.15, 5 * GIB) };
        self.others_processor <= processor
            // Unknown graphics load cannot establish that the computer is free.
            && self.graphics.is_some_and(|(used, video)| used <= graphics && video <= 0.02)
            && self.free_memory >= memory
            && !self.on_battery
    }
}

#[derive(Default)]
struct Judge {
    against: u32,
}

impl Judge {
    fn loads(&mut self, running: bool, loads: &Loads) -> bool {
        self.against = if loads.leave_room(running) == running { 0 } else { self.against + 1 };
        if self.against < IN_A_ROW {
            return running;
        }
        self.against = 0;
        !running
    }
}

pub fn spawn(shared: Weak<Shared>) {
    let spawned = thread::Builder::new().name("caretaker".into()).spawn(move || {
        crate::power::give_way();
        let unused_for = std::env::var("MESA_FREE_AFTER_SECONDS")
            .ok()
            .and_then(|seconds| seconds.parse().ok())
            .map_or(UNUSED_FOR, Duration::from_secs);
        let mut judge = Judge::default();
        let mut meter: Option<imp::Meter> = None;
        let mut measured = Instant::now();
        loop {
            let running = {
                let Some(shared) = shared.upgrade() else { break };
                if shared.control.is_shut() {
                    break;
                }
                let ours = Starts::WhenFree {
                    asked: None,
                    stopped: false,
                };
                let running = !shared.control.is_paused();
                if shared.control.starts() != ours || imp::unused_for() < unused_for {
                    meter = None;
                    judge = Judge::default();
                    if running && shared.control.starts() == ours {
                        shared.control.let_run(false);
                        eprintln!("Mesa: the computer is being used, so indexing waits");
                    }
                    false
                } else if unused_for.is_zero() {
                    // For tests: always free, whatever else is going on.
                    shared.control.let_run(true);
                    true
                } else if let Some(meter) = &mut meter {
                    if measured.elapsed() < LOADS_EVERY {
                        running
                    } else {
                        measured = Instant::now();
                        let loads = meter.read();
                        let free = judge.loads(running, &loads);
                        if free != running {
                            shared.control.let_run(free);
                            let what = if free { "starts" } else { "waits" };
                            eprintln!("Mesa: indexing {what} ({loads:?})");
                        }
                        free
                    }
                } else {
                    meter = Some(imp::Meter::new());
                    measured = Instant::now();
                    running
                }
            };
            thread::sleep(if running { LOOK_EVERY_RUNNING } else { LOOK_EVERY });
        }
    });
    if let Err(e) = spawned {
        eprintln!("Mesa: nothing starts indexing by itself: {e}");
    }
}

mod imp {
    use std::{collections::HashMap, time::Duration};

    use windows::{
        Win32::{
            Foundation::{CloseHandle, FILETIME},
            System::{
                Diagnostics::ToolHelp::{
                    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
                },
                Performance::{
                    PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE,
                    PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData,
                    PdhGetFormattedCounterArrayW, PdhOpenQueryW,
                },
                Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
                SystemInformation::{GetTickCount, GlobalMemoryStatusEx, MEMORYSTATUSEX},
                Threading::{
                    GetProcessTimes, GetSystemTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
                },
            },
            UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
        },
        core::w,
    };

    use super::Loads;

    pub fn unused_for() -> Duration {
        let mut last = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        if !unsafe { GetLastInputInfo(&mut last) }.as_bool() {
            return Duration::ZERO;
        }
        let now = unsafe { GetTickCount() };
        Duration::from_millis(u64::from(now.wrapping_sub(last.dwTime)))
    }

    /// Reads are over the time since the read before.
    pub struct Meter {
        graphics: Option<Graphics>,
        all: (u64, u64),
        ours: HashMap<u32, u64>,
    }

    impl Meter {
        pub fn new() -> Self {
            let graphics = Graphics::open();
            if let Some(graphics) = &graphics {
                unsafe { PdhCollectQueryData(graphics.query) };
            }
            Self {
                graphics,
                all: system_times(),
                ours: times_of(&family()),
            }
        }

        pub fn read(&mut self) -> Loads {
            let family = family();
            let (all, ours) = (system_times(), times_of(&family));
            let passed = all.1.saturating_sub(self.all.1).max(1) as f64;
            let busy = all.0.saturating_sub(self.all.0);
            let own: u64 = ours
                .iter()
                .map(|(id, &time)| time.saturating_sub(self.ours.get(id).copied().unwrap_or(0)))
                .sum();
            (self.all, self.ours) = (all, ours);
            let graphics = self.graphics.as_ref().and_then(|g| g.others(&family));

            let mut memory = MEMORYSTATUSEX {
                dwLength: size_of::<MEMORYSTATUSEX>() as u32,
                ..Default::default()
            };
            let known = unsafe { GlobalMemoryStatusEx(&mut memory) }.is_ok();
            let mut power = SYSTEM_POWER_STATUS::default();
            let on_battery = unsafe { GetSystemPowerStatus(&mut power) }.is_ok() && power.ACLineStatus == 0;
            Loads {
                others_processor: busy.saturating_sub(own) as f64 / passed,
                graphics,
                // What is promised to programs counts too: this computer's page file can be nearly full.
                free_memory: if known { memory.ullAvailPhys.min(memory.ullAvailPageFile) } else { 0 },
                on_battery,
            }
        }
    }

    fn ticks(time: FILETIME) -> u64 {
        (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
    }

    /// The busy time and the whole time of all processors together.
    fn system_times() -> (u64, u64) {
        let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
        if unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.is_err() {
            return (0, 0);
        }
        // The kernel time has the idle time in it.
        let whole = ticks(kernel) + ticks(user);
        (whole.saturating_sub(ticks(idle)), whole)
    }

    /// Mesa and everything it started.
    fn family() -> Vec<u32> {
        let mut parents: Vec<(u32, u32)> = Vec::new();
        if let Ok(snapshot) = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) } {
            let mut entry = PROCESSENTRY32W {
                dwSize: size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            let mut more = unsafe { Process32FirstW(snapshot, &mut entry) }.is_ok();
            while more {
                parents.push((entry.th32ProcessID, entry.th32ParentProcessID));
                more = unsafe { Process32NextW(snapshot, &mut entry) }.is_ok();
            }
            let _ = unsafe { CloseHandle(snapshot) };
        }
        let mut family = vec![std::process::id()];
        let mut at = 0;
        while let Some(&parent) = family.get(at) {
            for &(id, _) in parents.iter().filter(|&&(id, above)| above == parent && id != parent) {
                if !family.contains(&id) {
                    family.push(id);
                }
            }
            at += 1;
        }
        family
    }

    fn times_of(ids: &[u32]) -> HashMap<u32, u64> {
        ids.iter()
            .filter_map(|&id| unsafe {
                let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id).ok()?;
                let mut times = [FILETIME::default(); 4];
                let [made, ended, kernel, user] = &mut times;
                let read = GetProcessTimes(process, made, ended, kernel, user);
                let _ = CloseHandle(process);
                read.ok()?;
                Some((id, ticks(times[2]) + ticks(times[3])))
            })
            .collect()
    }

    struct Graphics {
        query: PDH_HQUERY,
        counter: PDH_HCOUNTER,
    }

    impl Drop for Graphics {
        fn drop(&mut self) {
            unsafe { PdhCloseQuery(self.query) };
        }
    }

    impl Graphics {
        fn open() -> Option<Self> {
            let mut query = PDH_HQUERY::default();
            if unsafe { PdhOpenQueryW(None, 0, &mut query) } != 0 {
                return None;
            }
            let mut graphics = Self {
                query,
                counter: PDH_HCOUNTER::default(),
            };
            let path = w!("\\GPU Engine(*)\\Utilization Percentage");
            let added = unsafe { PdhAddEnglishCounterW(query, path, 0, &mut graphics.counter) };
            (added == 0).then_some(graphics)
        }

        /// The busiest kind of engine, as the Task Manager counts it, and the engines that decode video.
        fn others(&self, family: &[u32]) -> Option<(f64, f64)> {
            let mut kinds: HashMap<String, f64> = HashMap::new();
            let mut measured = false;
            unsafe {
                if PdhCollectQueryData(self.query) != 0 {
                    return None;
                }
                let (mut bytes, mut count) = (0, 0);
                if PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, None)
                    != PDH_MORE_DATA
                {
                    return None;
                }
                let each = size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
                let mut items = vec![PDH_FMT_COUNTERVALUE_ITEM_W::default(); (bytes as usize).div_ceil(each)];
                let read = PdhGetFormattedCounterArrayW(
                    self.counter,
                    PDH_FMT_DOUBLE,
                    &mut bytes,
                    &mut count,
                    Some(items.as_mut_ptr()),
                );
                if read != 0 {
                    return None;
                }
                for item in items.iter().take(count as usize) {
                    let Ok(name) = item.szName.to_string() else { continue };
                    let Some((id, kind)) = engine(&name) else { continue };
                    if usable_counter(item.FmtValue.CStatus) {
                        let used = item.FmtValue.Anonymous.doubleValue;
                        if used.is_finite() && used >= 0.0 {
                            measured = true;
                            if !family.contains(&id) {
                                *kinds.entry(kind.to_owned()).or_default() += used / 100.0;
                            }
                        }
                    }
                }
            }
            let video = kinds
                .iter()
                .filter(|(kind, _)| kind.contains("Decode"))
                .map(|(_, used)| used)
                .sum();
            measured.then(|| (kinds.values().copied().fold(0.0, f64::max), video))
        }
    }

    pub(super) fn usable_counter(status: u32) -> bool {
        matches!(status, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA)
    }

    pub(super) fn engine(name: &str) -> Option<(u32, &str)> {
        let id = name.strip_prefix("pid_")?.split('_').next()?.parse().ok()?;
        Some((id, name.split_once("engtype_")?.1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUIET: Loads = Loads {
        others_processor: 0.05,
        graphics: Some((0.02, 0.0)),
        free_memory: 12 * GIB,
        on_battery: false,
    };

    #[test]
    fn starts_only_when_the_computer_stays_quiet() {
        let mut judge = Judge::default();
        assert!(!judge.loads(false, &QUIET), "one quiet moment isn't enough");
        assert!(judge.loads(false, &QUIET));

        let rendering = Loads {
            graphics: Some((0.8, 0.0)),
            ..QUIET
        };
        let mut judge = Judge::default();
        for loads in [&QUIET, &rendering, &QUIET, &rendering] {
            assert!(!judge.loads(false, loads));
        }
    }

    #[test]
    fn stops_for_other_work_but_not_for_one_jump() {
        let rendering = Loads {
            others_processor: 0.9,
            ..QUIET
        };
        let mut judge = Judge::default();
        assert!(judge.loads(true, &rendering));
        assert!(judge.loads(true, &QUIET));
        assert!(judge.loads(true, &rendering));
        assert!(!judge.loads(true, &rendering));
    }

    #[test]
    fn a_film_a_full_memory_or_the_battery_hold_it_back() {
        for loads in [
            Loads {
                graphics: Some((0.02, 0.05)),
                ..QUIET
            },
            Loads {
                free_memory: GIB,
                ..QUIET
            },
            Loads {
                on_battery: true,
                ..QUIET
            },
        ] {
            assert!(!loads.leave_room(false) && !loads.leave_room(true), "{loads:?}");
        }
        assert!(QUIET.leave_room(false) && QUIET.leave_room(true));
    }

    #[test]
    fn graphics_needs_a_valid_sample() {
        assert!(imp::usable_counter(0));
        assert!(imp::usable_counter(1));
        assert!(!imp::usable_counter(0xC0000BBA));
        let unknown = Loads {
            graphics: None,
            ..QUIET
        };
        let mut judge = Judge::default();
        assert!(!judge.loads(false, &unknown));
        assert!(!judge.loads(false, &unknown));
        assert!(judge.loads(true, &unknown));
        assert!(!judge.loads(true, &unknown));
    }

    #[test]
    fn reads_the_real_computer() {
        assert_eq!(
            imp::engine("pid_1234_luid_0x0_0xD_phys_0_eng_3_engtype_VideoDecode"),
            Some((1234, "VideoDecode"))
        );
        let mut meter = imp::Meter::new();
        thread::sleep(Duration::from_millis(300));
        let loads = meter.read();
        assert!((0.0..=1.0).contains(&loads.others_processor), "{loads:?}");
        assert!(loads.free_memory > 0, "{loads:?}");
        eprintln!("{loads:?}, unused for {:?}", imp::unused_for());
    }
}
