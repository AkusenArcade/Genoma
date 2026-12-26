//! Removable drives through udisks2 (`@genoma/drives`): what is plugged
//! in, its volumes, where they are mounted and how much room is left,
//! whether it is being written to, and mounting, unmounting and ejecting.
//! With `include_fixed`, the internal disks too, by the volumes mounted
//! somewhere of the user's (a data disk on /mnt), never the system's own.
//!
//! udisks is read whole (`GetManagedObjects`) once at the start and again
//! after any of its signals, once a burst has settled: plugging a stick in
//! is a dozen objects arriving. The write rate is the kernel's own count
//! (`/sys/block/<disk>/stat`), so a copy finished for the program that made
//! it but still in the page cache is still being written, and the stick is
//! not yet safe to pull. It and the free space are read once a second, and
//! only while a removable volume is mounted; an internal disk's free space,
//! which nobody pulls, every ten; otherwise nothing is read.

use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use calloop::channel::Sender;
use futures_util::StreamExt;
use genoma_core::reactive::{Signal, batch};
use zbus::{
    MatchRule, MessageStream, OwnedObjectPath, Variant as Value,
    message::Type,
    zvariant::OwnedVariant,
};

use crate::bus::{self, Bus};

const UDISKS: &str = "org.freedesktop.UDisks2";
const SETTLE: Duration = Duration::from_millis(250);
const SAMPLE: Duration = Duration::from_secs(1);
const SAMPLE_FIXED: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Volume {
    /// "/dev/sdb1".
    pub device: String,
    pub label: String,
    /// The filesystem: "vfat", "exfat", "ext4"…
    pub kind: String,
    /// Bytes.
    pub size: u64,
    pub mounts: Vec<String>,
    /// Bytes left on its first mount, while mounted.
    pub free: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drive {
    /// udisks' object path: stable while it stays plugged in.
    pub id: String,
    /// Vendor and model, else the first label, else the device.
    pub name: String,
    /// The whole disk, "/dev/sdb": what is powered off and counted.
    pub device: String,
    pub can_power_off: bool,
    /// A loop device set up by the user, counted with `include_loops`.
    pub is_loop: bool,
    /// An internal disk, counted with `include_fixed`: never ejected, its
    /// rate never read.
    pub fixed: bool,
    /// Bytes a second being written to it now; 0 while nothing is mounted.
    pub rate: f64,
    pub volumes: Vec<Volume>,
    /// "mounting", "unmounting", "ejecting", or "".
    pub busy: &'static str,
    /// Why the last action on it failed, or "".
    pub error: String,
}

pub enum Update {
    /// The drives, and every block device's udisks path.
    Drives(Vec<Drive>, HashMap<String, String>),
    /// Rates and free space, by drive id and by volume device.
    Usage(HashMap<String, f64>, HashMap<String, u64>),
    Busy(String, &'static str, String),
}

pub struct Drives {
    pub drives: Signal<Vec<Drive>>,
    loops: Arc<AtomicBool>,
    fixed: Arc<AtomicBool>,
    bus: RefCell<Option<(Bus, Sender<Update>)>>,
    /// Block device → udisks object path, from the last read.
    blocks: RefCell<HashMap<String, String>>,
}

impl Default for Drives {
    fn default() -> Self {
        Drives { drives: Signal::new(Vec::new()), loops: Arc::default(), fixed: Arc::default(), bus: RefCell::new(None), blocks: RefCell::default() }
    }
}

type Props = HashMap<String, OwnedVariant>;
type Interfaces = HashMap<String, Props>;

fn get<T: TryFrom<OwnedVariant>>(props: &Props, key: &str) -> Option<T> {
    props.get(key).and_then(|v| T::try_from(v.clone()).ok())
}

fn string(props: &Props, key: &str) -> String {
    get::<String>(props, key).unwrap_or_default().trim().to_owned()
}

/// udisks keeps paths as NUL-terminated bytes.
fn bytes(props: &Props, key: &str) -> String {
    let raw: Vec<u8> = get(props, key).unwrap_or_default();
    String::from_utf8_lossy(&raw.into_iter().filter(|b| *b != 0).collect::<Vec<_>>()).into_owned()
}

fn removable(drive: &Props) -> bool {
    get::<bool>(drive, "Removable").unwrap_or(false)
        || get::<bool>(drive, "MediaRemovable").unwrap_or(false)
        || matches!(string(drive, "ConnectionBus").as_str(), "usb" | "sdio" | "ieee1394")
}

/// Where the system itself is mounted: an internal disk's volume mounted
/// only there is not one of the user's places.
fn system_mount(mount: &str) -> bool {
    const WHOLE: [&str; 7] = ["/", "/home", "/root", "/srv", "/efi", "/opt", "/tmp"];
    const UNDER: [&str; 9] = ["/boot", "/usr", "/var", "/nix", "/gnu", "/snap", "/proc", "/sys", "/dev"];
    WHOLE.contains(&mount) || UNDER.iter().any(|u| mount == *u || mount.strip_prefix(u).is_some_and(|rest| rest.starts_with('/')))
        || (mount.starts_with("/run/") && !mount.starts_with("/run/media/"))
}

/// What counts besides the removable drives.
#[derive(Clone, Copy, Debug, Default)]
pub struct Include {
    /// Loop devices set up by `uid`.
    pub loops: bool,
    /// Internal disks, by their volumes mounted outside the system.
    pub fixed: bool,
}

/// A path a block names, unless it is "/": none.
fn named(props: &Props, key: &str) -> Option<String> {
    get::<OwnedObjectPath>(props, key).map(|p| p.as_str().to_owned()).filter(|p| p != "/" && !p.is_empty())
}

/// Whether a disk's `Id` ("by-id-nvme-Samsung_SSD_990_PRO_2TB_S6Z2") is of
/// the drive with this model and serial.
fn is_disk_of(id: &str, drive: &Props) -> bool {
    let word = |key| string(drive, key).replace(' ', "_");
    let (model, serial) = (word("Model"), word("Serial"));
    !model.is_empty() && !serial.is_empty() && id.contains(&model)
        && id.match_indices(&format!("_{serial}")).any(|(at, m)| matches!(id[at + m.len()..].chars().next(), None | Some('-' | '_')))
}

/// The drive a block device is on. udisks says it, but may start with its
/// drives there and some disks not told of them (`Drive` at "/", in 2.12
/// with NVMe disks): then a partition is on its disk's drive, and a disk on
/// the one with its serial. An internal disk with no drive at all is its
/// own, by its own path.
fn drive_of(objects: &HashMap<String, Interfaces>, path: &str) -> Option<String> {
    let ifaces = objects.get(path)?;
    let block = ifaces.get("org.freedesktop.UDisks2.Block")?;
    if let Some(drive) = named(block, "Drive") {
        return Some(drive);
    }
    if let Some(partition) = ifaces.get("org.freedesktop.UDisks2.Partition") {
        return named(partition, "Table").filter(|table| table != path).and_then(|table| drive_of(objects, &table));
    }
    // A loop device is of its file, an unlocked volume of the one it is in.
    if ifaces.contains_key("org.freedesktop.UDisks2.Loop") || named(block, "CryptoBackingDevice").is_some() {
        return None;
    }
    let id = string(block, "Id");
    let known = objects.iter().find(|(_, i)| i.get("org.freedesktop.UDisks2.Drive").is_some_and(|d| is_disk_of(&id, d)));
    known.map(|(p, _)| p.clone()).or_else(|| get(block, "HintSystem").unwrap_or(false).then(|| path.to_owned()))
}

/// The removable drives and what is on them, and every block device's path.
pub fn model(objects: &HashMap<String, Interfaces>, include: Include, uid: u32) -> (Vec<Drive>, HashMap<String, String>) {
    let mut drives: HashMap<String, Drive> = HashMap::new();
    let mut blocks = HashMap::new();
    for (path, ifaces) in objects {
        let Some(drive) = ifaces.get("org.freedesktop.UDisks2.Drive") else { continue };
        let fixed = !removable(drive);
        if fixed && !include.fixed {
            continue;
        }
        let name = [string(drive, "Vendor"), string(drive, "Model")].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ");
        let can_power_off = !fixed && get(drive, "CanPowerOff").unwrap_or(false);
        drives.insert(path.clone(), Drive { id: path.clone(), name, can_power_off, fixed, ..Drive::default() });
    }
    for (path, ifaces) in objects {
        let Some(block) = ifaces.get("org.freedesktop.UDisks2.Block") else { continue };
        if get(block, "HintIgnore").unwrap_or(false) {
            continue;
        }
        let device = Some(bytes(block, "PreferredDevice")).filter(|d| !d.is_empty()).unwrap_or_else(|| bytes(block, "Device"));
        blocks.insert(device.clone(), path.clone());
        let mut owner = drive_of(objects, path).unwrap_or_default();
        // A loop device has no drive: it is its own.
        if let Some(lp) = ifaces.get("org.freedesktop.UDisks2.Loop") {
            if include.loops && get::<u32>(lp, "SetupByUID") == Some(uid) {
                owner = path.clone();
                let backing = bytes(lp, "BackingFile");
                let name = backing.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or(&device).to_owned();
                drives.entry(owner.clone()).or_insert_with(|| Drive { id: owner.clone(), name, device: device.clone(), is_loop: true, ..Drive::default() });
            }
        }
        // An internal disk that is its own drive, met by it or by one of
        // its partitions.
        if include.fixed && !drives.contains_key(&owner) && objects.get(&owner).is_some_and(|o| !o.contains_key("org.freedesktop.UDisks2.Drive")) {
            drives.insert(owner.clone(), Drive { id: owner.clone(), fixed: true, ..Drive::default() });
        }
        let Some(drive) = drives.get_mut(&owner) else { continue };
        if !ifaces.contains_key("org.freedesktop.UDisks2.Partition") && !drive.is_loop {
            // The whole disk: what is counted and powered off.
            drive.device = device.clone();
        }
        let Some(fs) = ifaces.get("org.freedesktop.UDisks2.Filesystem") else { continue };
        let mounts: Vec<Vec<u8>> = get(fs, "MountPoints").unwrap_or_default();
        let mut mounts: Vec<String> = mounts
            .into_iter()
            .map(|m| String::from_utf8_lossy(&m.into_iter().filter(|b| *b != 0).collect::<Vec<_>>()).into_owned())
            .filter(|m| !m.is_empty())
            .collect();
        // An internal disk's volume is there by where the user has it.
        if drive.fixed {
            mounts.retain(|m| !system_mount(m));
            if mounts.is_empty() {
                continue;
            }
        }
        let label = Some(string(block, "IdLabel")).filter(|l| !l.is_empty()).unwrap_or_else(|| string(block, "HintName"));
        drive.volumes.push(Volume { device, label, kind: string(block, "IdType"), size: get(block, "Size").unwrap_or(0), mounts, free: None });
    }
    let mut list: Vec<Drive> = drives
        .into_values()
        .filter_map(|mut d| {
            // A card reader with no card has nothing to open.
            if d.volumes.is_empty() {
                return None;
            }
            d.volumes.sort_by(|a, b| a.device.cmp(&b.device));
            if d.device.is_empty() {
                d.device = d.volumes[0].device.clone();
            }
            if d.name.is_empty() {
                d.name = d.volumes.iter().map(|v| v.label.clone()).find(|l| !l.is_empty()).unwrap_or_else(|| d.device.rsplit('/').next().unwrap_or("").to_owned());
            }
            Some(d)
        })
        .collect();
    list.sort_by(|a, b| a.device.cmp(&b.device));
    (list, blocks)
}

async fn read(conn: &zbus::Connection, include: Include) -> zbus::Result<(Vec<Drive>, HashMap<String, String>)> {
    let manager = zbus::fdo::ObjectManagerProxy::builder(conn).destination(UDISKS).path("/org/freedesktop/UDisks2").build().await?;
    let objects: HashMap<String, Interfaces> = manager
        .get_managed_objects()
        .await?
        .into_iter()
        .map(|(path, ifaces)| {
            let ifaces = ifaces.into_iter().map(|(name, props)| (name.to_string(), props.into_iter().map(|(k, v)| (k.to_string(), v)).collect())).collect();
            (path.as_str().to_owned(), ifaces)
        })
        .collect();
    // SAFETY: getuid cannot fail.
    let uid = unsafe { libc::getuid() };
    Ok(model(&objects, include, uid))
}

/// Field 7 of `/sys/block/<disk>/stat`: sectors written, always 512 bytes.
fn sectors_written(device: &str) -> Option<u64> {
    let name = std::fs::canonicalize(device).ok()?.file_name()?.to_str()?.to_owned();
    std::fs::read_to_string(format!("/sys/block/{name}/stat")).ok()?.split_whitespace().nth(6)?.parse().ok()
}

fn free_bytes(mount: &str) -> Option<u64> {
    let path = std::ffi::CString::new(mount).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: a valid C string and a zeroed struct for the kernel to fill.
    (unsafe { libc::statvfs(path.as_ptr(), &mut stat) } == 0).then(|| stat.f_bavail as u64 * stat.f_frsize as u64)
}

/// udisks' refusal in words a person can act on.
fn reason(e: &zbus::Error) -> String {
    if let zbus::Error::MethodError(name, said, _) = e {
        let name = name.as_str();
        if name.ends_with("DeviceBusy") {
            return "In use: close what has a file open on it".into();
        }
        if name.contains("NotAuthorized") {
            return "Not allowed".into();
        }
        if let Some(said) = said {
            return said.rsplit(": ").next().unwrap_or(said).trim().to_owned();
        }
        return name.rsplit('.').next().unwrap_or(name).to_owned();
    }
    e.to_string()
}

async fn call(conn: &zbus::Connection, path: &str, interface: &str, method: &str) -> zbus::Result<()> {
    let proxy = zbus::Proxy::new(conn, UDISKS, path.to_owned(), interface.to_owned()).await?;
    let options: HashMap<&str, Value> = HashMap::new();
    proxy.call_method(method, &(options,)).await.map(|_| ())
}

/// What an action does, step by step, once the paths are known.
enum Step {
    Mount(String),
    Unmount(String),
    PowerOff(String),
    DeleteLoop(String),
}

impl Drives {
    pub fn apply(&self, update: Update) {
        batch(|| match update {
            Update::Drives(fresh, blocks) => {
                *self.blocks.borrow_mut() = blocks;
                let old = self.drives.get_untracked().unwrap_or_default();
                let list: Vec<Drive> = fresh
                    .into_iter()
                    .map(|mut d| {
                        if let Some(was) = old.iter().find(|o| o.id == d.id) {
                            (d.busy, d.error, d.rate) = (was.busy, was.error.clone(), was.rate);
                            for v in &mut d.volumes {
                                if !v.mounts.is_empty() {
                                    v.free = was.volumes.iter().find(|o| o.device == v.device).and_then(|o| o.free);
                                }
                            }
                        }
                        d
                    })
                    .collect();
                if old != list {
                    self.drives.set(list);
                }
            }
            Update::Usage(rates, free) => {
                let old = self.drives.get_untracked().unwrap_or_default();
                let mut list = old.clone();
                for d in &mut list {
                    d.rate = rates.get(&d.id).copied().unwrap_or(0.0);
                    for v in &mut d.volumes {
                        v.free = free.get(&v.device).copied();
                    }
                }
                if old != list {
                    self.drives.set(list);
                }
            }
            Update::Busy(id, busy, error) => {
                let mut list = self.drives.get_untracked().unwrap_or_default();
                if let Some(d) = list.iter_mut().find(|d| d.id == id) {
                    (d.busy, d.error) = (busy, error);
                    self.drives.set(list);
                }
            }
        });
    }

    pub fn start(&self, bus: &Bus, post: Sender<Update>) {
        *self.bus.borrow_mut() = Some((bus.clone(), post.clone()));
        let (pause, include) = (bus.clone(), self.include());
        bus.spawn("drives", async move {
            let conn = bus::system().await?;
            let rule = MatchRule::builder().msg_type(Type::Signal).sender(UDISKS).build()?;
            let mut stream = pause.drained("drives signals", MessageStream::for_match_rule(rule, &conn, None).await?);
            let (mut drives, blocks) = read(&conn, include()).await?;
            let _ = post.send(Update::Drives(drives.clone(), blocks));
            let mut written: HashMap<String, (u64, Instant)> = HashMap::new();
            // The room left read at once, not a tick later.
            let mut first = true;
            loop {
                let mounted = |fixed: bool| drives.iter().any(|d| d.fixed == fixed && d.volumes.iter().any(|v| !v.mounts.is_empty()));
                let every = if first && (mounted(false) || mounted(true)) {
                    Some(Duration::ZERO)
                } else if mounted(false) {
                    Some(SAMPLE)
                } else if mounted(true) {
                    Some(SAMPLE_FIXED)
                } else {
                    None
                };
                first = false;
                let tick = pause.clone();
                let tick = Box::pin(async move {
                    match every {
                        Some(every) => tick.sleep(every).await,
                        None => std::future::pending::<()>().await,
                    }
                });
                match futures_util::future::select(stream.next(), tick).await {
                    futures_util::future::Either::Left((None, _)) => break,
                    futures_util::future::Either::Left((Some(_), _)) => {
                        pause.sleep(SETTLE).await;
                        while let Some(Some(_)) = futures_util::FutureExt::now_or_never(stream.next()) {}
                        match read(&conn, include()).await {
                            Ok((fresh, blocks)) => {
                                drives = fresh;
                                let _ = post.send(Update::Drives(drives.clone(), blocks));
                            }
                            Err(e) => log::warn!("drives: {e}"),
                        }
                    }
                    futures_util::future::Either::Right(_) => {}
                }
                // The rate and the room left, while anything is mounted.
                let now = Instant::now();
                let mut rates = HashMap::new();
                let mut free = HashMap::new();
                for d in &drives {
                    let mounted: Vec<&Volume> = d.volumes.iter().filter(|v| !v.mounts.is_empty()).collect();
                    if mounted.is_empty() {
                        written.remove(&d.id);
                        continue;
                    }
                    for v in mounted {
                        if let Some(bytes) = free_bytes(&v.mounts[0]) {
                            free.insert(v.device.clone(), bytes);
                        }
                    }
                    if d.fixed {
                        continue;
                    }
                    let count = sectors_written(&d.device);
                    if let (Some(count), Some((last, at))) = (count, written.get(&d.id)) {
                        let seconds = now.duration_since(*at).as_secs_f64();
                        if seconds > 0.0 {
                            rates.insert(d.id.clone(), (count.saturating_sub(*last) * 512) as f64 / seconds);
                        }
                    }
                    if let Some(count) = count {
                        written.insert(d.id.clone(), (count, now));
                    }
                }
                let _ = post.send(Update::Usage(rates, free));
            }
            Ok(())
        });
    }

    /// Counts loop devices set up by this user as drives: a stick to try
    /// an interface with, made of a file.
    pub fn include_loops(&self, on: bool) {
        if self.loops.swap(on, Ordering::Relaxed) != on {
            self.read_again();
        }
    }

    /// Counts the internal disks too, by their volumes mounted outside the
    /// system (a data disk on /mnt/data, not / or /home): what a file
    /// manager lists beside the sticks.
    pub fn include_fixed(&self, on: bool) {
        if self.fixed.swap(on, Ordering::Relaxed) != on {
            self.read_again();
        }
    }

    /// What counts, as it is when asked.
    fn include(&self) -> impl Fn() -> Include + Send + 'static {
        let (loops, fixed) = (self.loops.clone(), self.fixed.clone());
        move || Include { loops: loops.load(Ordering::Relaxed), fixed: fixed.load(Ordering::Relaxed) }
    }

    fn read_again(&self) {
        let Some((bus, post)) = self.bus.borrow().clone() else { return };
        let include = self.include();
        bus.spawn("drives", async move {
            let conn = bus::system().await?;
            let (drives, blocks) = read(&conn, include()).await?;
            let _ = post.send(Update::Drives(drives, blocks));
            Ok(())
        });
    }

    fn drive_of_volume(&self, device: &str) -> Option<Drive> {
        self.drives.get_untracked().unwrap_or_default().into_iter().find(|d| d.volumes.iter().any(|v| v.device == device))
    }

    /// Runs `steps` on the bus thread, the drive marked `busy` until they
    /// end, and their failure kept on it.
    fn act(&self, drive: &Drive, busy: &'static str, steps: Vec<Step>) -> Result<(), String> {
        if !drive.busy.is_empty() {
            return Err(format!("{} is {}", drive.name, drive.busy));
        }
        let Some((bus, post)) = self.bus.borrow().clone() else { return Err("drives: the service has not started".into()) };
        let id = drive.id.clone();
        self.apply(Update::Busy(id.clone(), busy, String::new()));
        let include = self.include();
        bus.spawn("drives action", async move {
            let conn = bus::system().await?;
            let mut error = String::new();
            for step in steps {
                let result = match &step {
                    Step::Mount(p) => call(&conn, p, "org.freedesktop.UDisks2.Filesystem", "Mount").await,
                    Step::Unmount(p) => call(&conn, p, "org.freedesktop.UDisks2.Filesystem", "Unmount").await,
                    Step::PowerOff(p) => call(&conn, p, "org.freedesktop.UDisks2.Drive", "PowerOff").await,
                    Step::DeleteLoop(p) => call(&conn, p, "org.freedesktop.UDisks2.Loop", "Delete").await,
                };
                if let Err(e) = result {
                    error = reason(&e);
                    break;
                }
            }
            let _ = post.send(Update::Busy(id, "", error));
            // The signals bring the new state; ask once more in case they
            // came before the mark went.
            if let Ok((drives, blocks)) = read(&conn, include()).await {
                let _ = post.send(Update::Drives(drives, blocks));
            }
            Ok(())
        });
        Ok(())
    }

    fn block_path(&self, device: &str) -> Result<String, String> {
        self.blocks.borrow().get(device).cloned().ok_or_else(|| format!("no volume {device}"))
    }

    pub fn mount(&self, device: &str) -> Result<(), String> {
        let drive = self.drive_of_volume(device).ok_or_else(|| format!("no volume {device}"))?;
        self.act(&drive, "mounting", vec![Step::Mount(self.block_path(device)?)])
    }

    pub fn unmount(&self, device: &str) -> Result<(), String> {
        let drive = self.drive_of_volume(device).ok_or_else(|| format!("no volume {device}"))?;
        self.act(&drive, "unmounting", vec![Step::Unmount(self.block_path(device)?)])
    }

    /// Unmounts every mounted volume, which waits for the last of the
    /// writing, then powers the drive off (a loop device is deleted), so it
    /// leaves the list when it really is safe to pull.
    pub fn eject(&self, id: &str) -> Result<(), String> {
        let drive = self.drives.get_untracked().unwrap_or_default().into_iter().find(|d| d.id == id).ok_or_else(|| format!("no drive {id}"))?;
        let mut steps = Vec::new();
        for v in drive.volumes.iter().filter(|v| !v.mounts.is_empty()) {
            steps.push(Step::Unmount(self.block_path(&v.device)?));
        }
        if drive.is_loop {
            steps.push(Step::DeleteLoop(drive.id.clone()));
        } else if drive.can_power_off {
            steps.push(Step::PowerOff(drive.id.clone()));
        }
        self.act(&drive, "ejecting", steps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v<T: Into<Value<'static>>>(value: T) -> OwnedVariant {
        OwnedVariant::try_from(value.into()).unwrap()
    }

    fn props(list: Vec<(&str, OwnedVariant)>) -> Props {
        list.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
    }

    fn path(p: &str) -> OwnedVariant {
        v(OwnedObjectPath::try_from(p.to_owned()).unwrap())
    }

    #[test]
    fn a_stick_and_its_volumes() {
        let drive = "/org/freedesktop/UDisks2/drives/Stick";
        let mut objects: HashMap<String, Interfaces> = HashMap::new();
        objects.insert(drive.into(), HashMap::from([("org.freedesktop.UDisks2.Drive".into(), props(vec![
            ("Vendor", v("SanDisk ")), ("Model", v("Cruzer")), ("Removable", v(true)), ("CanPowerOff", v(true)),
        ]))]));
        objects.insert("/org/freedesktop/UDisks2/drives/Nvme".into(), HashMap::from([("org.freedesktop.UDisks2.Drive".into(), props(vec![
            ("Model", v("Internal")), ("ConnectionBus", v("")),
        ]))]));
        objects.insert("/b/sdb".into(), HashMap::from([("org.freedesktop.UDisks2.Block".into(), props(vec![
            ("Device", v(b"/dev/sdb\0".to_vec())), ("Drive", path(drive)), ("Size", v(8_000_000_000u64)),
        ]))]));
        objects.insert("/b/sdb1".into(), HashMap::from([
            ("org.freedesktop.UDisks2.Block".into(), props(vec![
                ("Device", v(b"/dev/sdb1\0".to_vec())), ("Drive", path(drive)), ("IdLabel", v("PHOTOS")), ("IdType", v("vfat")), ("Size", v(7_900_000_000u64)),
            ])),
            ("org.freedesktop.UDisks2.Partition".into(), Props::new()),
            ("org.freedesktop.UDisks2.Filesystem".into(), props(vec![("MountPoints", v(vec![b"/run/media/me/PHOTOS\0".to_vec()]))])),
        ]));
        let (list, blocks) = model(&objects, Include::default(), 1000);
        assert_eq!(list.len(), 1, "the internal drive is left out");
        let d = &list[0];
        assert_eq!((d.name.as_str(), d.device.as_str(), d.can_power_off), ("SanDisk Cruzer", "/dev/sdb", true));
        assert_eq!(d.volumes.len(), 1);
        assert_eq!((d.volumes[0].label.as_str(), d.volumes[0].kind.as_str()), ("PHOTOS", "vfat"));
        assert_eq!(d.volumes[0].mounts, ["/run/media/me/PHOTOS"]);
        assert_eq!(blocks.get("/dev/sdb1").map(String::as_str), Some("/b/sdb1"));
    }

    #[test]
    fn an_internal_disk_by_where_the_user_has_it() {
        let mut objects: HashMap<String, Interfaces> = HashMap::new();
        for (name, model) in [("System", "Samsung 990"), ("Data", "WD Black")] {
            objects.insert(format!("/d/{name}"), HashMap::from([("org.freedesktop.UDisks2.Drive".into(), props(vec![
                ("Model", v(model)), ("ConnectionBus", v("")), ("CanPowerOff", v(true)),
            ]))]));
        }
        let volume = |device: &str, drive: &str, label: &str, mounts: Vec<&str>| -> Interfaces {
            let mounts: Vec<Vec<u8>> = mounts.into_iter().map(|m| format!("{m}\0").into_bytes()).collect();
            HashMap::from([
                ("org.freedesktop.UDisks2.Block".into(), props(vec![
                    ("Device", v(format!("{device}\0").into_bytes())), ("Drive", path(drive)), ("IdLabel", v(label.to_owned())), ("IdType", v("btrfs")), ("Size", v(1_000u64)),
                ])),
                ("org.freedesktop.UDisks2.Partition".into(), Props::new()),
                ("org.freedesktop.UDisks2.Filesystem".into(), props(vec![("MountPoints", v(mounts))])),
            ])
        };
        objects.insert("/b/nvme0n1p1".into(), volume("/dev/nvme0n1p1", "/d/System", "", vec!["/boot"]));
        objects.insert("/b/nvme0n1p2".into(), volume("/dev/nvme0n1p2", "/d/System", "", vec!["/", "/home", "/var/log", "/srv"]));
        objects.insert("/b/nvme1n1p1".into(), volume("/dev/nvme1n1p1", "/d/Data", "Gen5", vec!["/mnt/Gen5"]));
        objects.insert("/b/nvme1n1p2".into(), volume("/dev/nvme1n1p2", "/d/Data", "Windows", vec![]));
        assert!(model(&objects, Include::default(), 1000).0.is_empty(), "internal disks only when asked for");
        let (list, _) = model(&objects, Include { fixed: true, ..Include::default() }, 1000);
        assert_eq!(list.len(), 1, "the system's disk is left out");
        let d = &list[0];
        assert!(d.fixed && !d.can_power_off);
        assert_eq!(d.volumes.len(), 1, "only what is mounted outside the system");
        assert_eq!((d.volumes[0].label.as_str(), d.volumes[0].mounts.as_slice()), ("Gen5", ["/mnt/Gen5".to_owned()].as_slice()));
        for (mount, system) in [("/", true), ("/boot/efi", true), ("/var/lib/docker", true), ("/run/user/1000/doc", true),
            ("/mnt", false), ("/mnt/data", false), ("/run/media/me/X", false), ("/home/me/disk", false), ("/variety", false)] {
            assert_eq!(system_mount(mount), system, "{mount}");
        }
    }

    /// udisks 2.12 may start with its drives there and the disks' blocks
    /// not told of them, `Drive` left at "/": seen on two NVMe disks of
    /// three (Genoma #1).
    #[test]
    fn a_disk_not_told_of_its_drive() {
        let block = |device: &str, id: &str, more: Vec<(&str, Props)>| -> Interfaces {
            let mut ifaces = HashMap::from([("org.freedesktop.UDisks2.Block".to_owned(), props(vec![
                ("Device", v(format!("{device}\0").into_bytes())), ("Drive", path("/")), ("Id", v(id.to_owned())),
                ("IdLabel", v("")), ("HintSystem", v(true)), ("Size", v(1_000u64)),
            ]))]);
            ifaces.extend(more.into_iter().map(|(name, p)| (format!("org.freedesktop.UDisks2.{name}"), p)));
            ifaces
        };
        let part = |table: &str, mount: &str| vec![
            ("Partition", props(vec![("Table", path(table))])),
            ("Filesystem", props(vec![("MountPoints", v(vec![format!("{mount}\0").into_bytes()]))])),
        ];
        let drive = |model: &str, serial: &str, bus: &str| -> Interfaces {
            HashMap::from([("org.freedesktop.UDisks2.Drive".to_owned(), props(vec![
                ("Model", v(model.to_owned())), ("Serial", v(serial.to_owned())), ("ConnectionBus", v(bus.to_owned())), ("CanPowerOff", v(bus == "usb")),
            ]))])
        };
        let objects: HashMap<String, Interfaces> = HashMap::from([
            // Its drive is there, by its serial; another's starts the same.
            ("/d/Data".into(), drive("MSI M560 2TB", "5112507", "")),
            ("/d/Other".into(), drive("MSI M560 2TB", "511250", "")),
            ("/b/nvme1n1".into(), block("/dev/nvme1n1", "by-id-nvme-MSI_M560_2TB_5112507", vec![("NVMe.Namespace", Props::new())])),
            ("/b/nvme1n1p1".into(), block("/dev/nvme1n1p1", "by-id-nvme-MSI_M560_2TB_5112507-part1", part("/b/nvme1n1", "/mnt/Gen5"))),
            // The system's, the same way.
            ("/d/System".into(), drive("Samsung 990", "S6Z2", "")),
            ("/b/nvme0n1".into(), block("/dev/nvme0n1", "by-id-nvme-Samsung_990_S6Z2", vec![])),
            ("/b/nvme0n1p1".into(), block("/dev/nvme0n1p1", "by-id-nvme-Samsung_990_S6Z2-part1", part("/b/nvme0n1", "/home"))),
            // No drive of its anywhere: it is its own.
            ("/b/nvme2n1".into(), block("/dev/nvme2n1", "", vec![])),
            ("/b/nvme2n1p1".into(), block("/dev/nvme2n1p1", "", part("/b/nvme2n1", "/mnt/games"))),
            // A stick, still one.
            ("/d/Stick".into(), drive("Cruzer", "4C53", "usb")),
            ("/b/sda".into(), block("/dev/sda", "by-id-usb-SanDisk_Cruzer_4C53-0:0", vec![])),
            ("/b/sda1".into(), block("/dev/sda1", "by-id-usb-SanDisk_Cruzer_4C53-0:0-part1", part("/b/sda", "/run/media/me/X"))),
            // Neither a loop device nor an unlocked volume is an internal disk.
            ("/b/loop0".into(), block("/dev/loop0", "", vec![("Loop", Props::new()), ("Filesystem", props(vec![("MountPoints", v(vec![b"/mnt/iso\0".to_vec()]))]))])),
            ("/b/dm0".into(), {
                let mut b = block("/dev/dm-0", "", vec![("Filesystem", props(vec![("MountPoints", v(vec![b"/run/media/me/safe\0".to_vec()]))]))]);
                b.get_mut("org.freedesktop.UDisks2.Block").unwrap().insert("CryptoBackingDevice".into(), path("/b/sdb1"));
                b
            }),
        ]);
        let told = |include: Include| -> Vec<(String, String, String, bool, bool, Vec<String>)> {
            let list = model(&objects, include, 1000).0;
            list.into_iter().map(|d| (d.id, d.name, d.device, d.fixed, d.can_power_off, d.volumes.into_iter().flat_map(|v| v.mounts).collect())).collect()
        };
        let one = |id: &str, name: &str, device: &str, fixed: bool, mount: &str| (id.to_owned(), name.to_owned(), device.to_owned(), fixed, !fixed, vec![mount.to_owned()]);
        let stick = one("/d/Stick", "Cruzer", "/dev/sda", false, "/run/media/me/X");
        assert_eq!(told(Include::default()), [stick.clone()], "internal disks only when asked for");
        assert_eq!(told(Include { fixed: true, ..Include::default() }), [
            one("/d/Data", "MSI M560 2TB", "/dev/nvme1n1", true, "/mnt/Gen5"),
            one("/b/nvme2n1", "nvme2n1", "/dev/nvme2n1", true, "/mnt/games"),
            stick,
        ]);
    }
}
