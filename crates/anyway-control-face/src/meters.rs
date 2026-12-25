// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A device's level meters over AES70, by the standard's own classes: a
//! peak and an RMS `OcaAudioLevelSensor` per channel of the card's inputs
//! and outputs, of each send, and of what is received for each output; and
//! per group one `OcaNumericObserverList` that tells every reading of the
//! group in one notification each period (AES70-1-2024 8.6.4, 9.5), so that
//! what a controller gets a second does not grow with the channels.
//!
//! The host measures only while [`Meters::watched`] says so, and calls
//! [`Meters::refresh`] each [`PERIOD_MS`] with what it measured. A channel
//! it did not measure is `None`: its sensors' state is `Unknown`, and its
//! readings and its values in the lists NaN, never the reading of silence.
//! When nobody watches any more, `watched` makes every value unknown itself:
//! no level stands that nobody measures.
//!
//! The sensors and the lists are read-only and not lockable (AES70-2-2024
//! B.3.1): a lock on a sensor would keep its reading from a session that a
//! list tells it to, and one on a list would leave every other watcher with
//! nothing while the host measures on.
//!
//! The order of a list is the peak then the RMS of each channel, the
//! channels in port order; in [`roles::SEND_LEVELS`] the sends in the order of the
//! transport object's output endpoints, each with its channels in order. A
//! host that has told an endpoint change before it calls `refresh`
//! ([`crate::announce`] first) keeps the two in step on every session.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use anyway_control_device::controls::{AudioLevelSensor, NumericObserverList};
use anyway_control_device::model::{
    oca_level_sensor, MethodId, OcaBaseDataType, OcaLevelMeterLaw, OcaProperty,
    OcaPropertyDescriptor, OcaSensorReadingState,
};
use anyway_control_device::{AddError, Block, Device, Handle};

use crate::numbers::roles;

/// How often the host measures and [`Meters::refresh`] tells, in ms: ten
/// times a second.
pub const PERIOD_MS: u64 = 100;
/// The sensors' range, dBFS: from one step of 24-bit audio to full scale.
pub const MIN_DBFS: f32 = -144.0;
/// See [`MIN_DBFS`].
pub const MAX_DBFS: f32 = 0.0;
/// A sample peak at or above this has reached full scale (within one step
/// of 16-bit audio): the peak sensor's state is `Overrange`.
pub const CLIP_DBFS: f32 = -0.0003;
/// How long a read of a meter (rather than a subscription) keeps the
/// measuring on, in ms.
pub const ASKED_KEEPS_MS: u64 = 5_000;
/// How long values stand with no [`Meters::refresh`], in ms (ten periods):
/// a host held up leaves no old level standing.
pub const STALE_MS: u64 = 10 * PERIOD_MS;
/// The most `PropertyChanged` a second all the sensors raise together, for
/// a controller that subscribes to every one of them: each waits longer the
/// more there are, holding its peak.
pub const SENSOR_CHANGES_PER_S: u64 = 100;

/// One channel's level over a period, in dBFS: the largest sample, and the
/// root of the mean square (a full-scale sine reads -3.01). Digital silence
/// is minus infinity.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct Level {
    pub peak_db: f32,
    pub rms_db: f32,
}

impl Level {
    /// The level of a channel whose peak and RMS were measured.
    pub fn new(peak_db: f32, rms_db: f32) -> Level {
        Level { peak_db, rms_db }
    }
}

/// What was measured in one period; `None` for a channel that was not.
/// Made with [`MeterFrame::default`] (no channels) and its fields set, or
/// with [`MeterFrame::sized`].
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct MeterFrame {
    /// By input port.
    pub inputs: Vec<Option<Level>>,
    /// By output port: the card's outputs, then the further outputs of
    /// [`Host::more_outputs`](crate::Host::more_outputs), in the order of
    /// GetPorts.
    pub outputs: Vec<Option<Level>>,
    /// By output port: the received audio routed to it.
    pub receives: Vec<Option<Level>>,
    /// By send, in the transport object's order, and channel.
    pub sends: Vec<Vec<Option<Level>>>,
}

impl MeterFrame {
    /// `inputs` inputs and `outputs` outputs, what is received for each
    /// output, and a send for each of `sends`, of that many channels; none
    /// measured.
    pub fn sized(inputs: usize, outputs: usize, sends: &[usize]) -> MeterFrame {
        MeterFrame {
            inputs: alloc::vec![None; inputs],
            outputs: alloc::vec![None; outputs],
            receives: alloc::vec![None; outputs],
            sends: sends.iter().map(|&n| alloc::vec![None; n]).collect(),
        }
    }

    /// Whether `self` and `other` have the same channels.
    pub fn same_shape(&self, other: &MeterFrame) -> bool {
        self.inputs.len() == other.inputs.len()
            && self.outputs.len() == other.outputs.len()
            && self.receives.len() == other.receives.len()
            && self.sends.len() == other.sends.len()
            && self
                .sends
                .iter()
                .zip(&other.sends)
                .all(|(a, b)| a.len() == b.len())
    }

    /// The same channels, none measured.
    #[must_use]
    pub fn unmeasured(&self) -> MeterFrame {
        MeterFrame {
            inputs: alloc::vec![None; self.inputs.len()],
            outputs: alloc::vec![None; self.outputs.len()],
            receives: alloc::vec![None; self.receives.len()],
            sends: self
                .sends
                .iter()
                .map(|s| alloc::vec![None; s.len()])
                .collect(),
        }
    }
}

/// A channel's two sensors.
#[derive(Clone, Copy, Debug)]
struct Pair {
    peak: Handle<AudioLevelSensor>,
    rms: Handle<AudioLevelSensor>,
}

/// One group's list and the sensors made for it so far. A device has no
/// call that removes an object, so the sensors of a channel that is gone
/// stay, `Unknown`, out of the list, and serve the next channel there.
#[derive(Debug)]
struct Group {
    list: Handle<NumericObserverList>,
    /// By channel, or by send and channel.
    pairs: Vec<Vec<Pair>>,
    /// The channels in the list, as last told.
    shape: Vec<usize>,
}

/// The meters on a device.
#[derive(Debug)]
pub struct Meters {
    block: Handle<Block>,
    /// Inputs, outputs, receives, sends.
    groups: [Group; 4],
    /// A controller read a meter.
    asked: Arc<AtomicBool>,
    asked_until: Option<u64>,
    /// Somebody watched when last asked.
    was_watched: bool,
    /// A sensor is subscribed to, or a meter was read: the sensors are set
    /// too, not the lists alone.
    sensors_wanted: bool,
    /// The sensors hold readings.
    sensors_set: bool,
    /// When the lists were last given values, while they hold them.
    refreshed: Option<u64>,
    /// Sensors made.
    sensors: u64,
}

/// What each group's channels are called in the sensors' roles.
const NAMES: [&str; 4] = ["Input", "Output", "Receive", "Send"];
const SENDS: usize = 3;

fn channel_role(group: usize, i: usize, ch: usize) -> String {
    if group == SENDS {
        format!("Send {} Channel {}", i + 1, ch + 1)
    } else {
        format!("{} {}", NAMES[group], ch + 1)
    }
}

/// A channel's values in a list.
fn values(l: Option<Level>) -> [f64; 2] {
    let v = |db: f32| {
        if db.is_nan() {
            f64::NAN
        } else {
            f64::from(db.max(MIN_DBFS))
        }
    };
    l.map_or([f64::NAN; 2], |l| [v(l.peak_db), v(l.rms_db)])
}

/// A sensor's state for `db`, in range up to `max`.
fn state_of(db: Option<f32>, max: f32) -> OcaSensorReadingState {
    match db {
        None => OcaSensorReadingState::Unknown,
        Some(d) if d.is_nan() => OcaSensorReadingState::Unknown,
        Some(d) if d >= max => OcaSensorReadingState::Overrange,
        Some(d) if d < MIN_DBFS => OcaSensorReadingState::Underrange,
        Some(_) => OcaSensorReadingState::Valid,
    }
}

impl Meters {
    /// Adds the block [`roles::METERS`] and its four observer lists to
    /// `device`, observing nothing; the sensors come with the first
    /// [`Meters::refresh`] that has channels.
    ///
    /// # Errors
    ///
    /// [`AddError::RoleInUse`] when the root block has a member of that
    /// name.
    pub fn build(device: &mut Device) -> Result<Meters, AddError> {
        let root = device.root();
        let block = device.add(root, roles::METERS, Block::with_label(roles::METERS))?;
        let asked = Arc::new(AtomicBool::new(false));
        let mut group = |role: &str| -> Result<Group, AddError> {
            let list =
                NumericObserverList::new(role, PERIOD_MS as f32 / 1000.0).with_asked(asked.clone());
            let list = device.add(block, role, list)?;
            device.set_lockable(list.ono(), false);
            Ok(Group {
                list,
                pairs: Vec::new(),
                shape: Vec::new(),
            })
        };
        let groups = [
            group(roles::INPUT_LEVELS)?,
            group(roles::OUTPUT_LEVELS)?,
            group(roles::RECEIVE_LEVELS)?,
            group(roles::SEND_LEVELS)?,
        ];
        Ok(Meters {
            block,
            groups,
            asked,
            asked_until: None,
            was_watched: false,
            sensors_wanted: false,
            sensors_set: false,
            refreshed: None,
            sensors: 0,
        })
    }

    /// Whether anybody watches at `now_ms`: a session is subscribed to a
    /// list or a sensor and the device's notifications are on, or one was
    /// read within [`ASKED_KEEPS_MS`]. (The first read finds `Unknown`:
    /// nothing was measured before it.) Ask it before each period, and stop
    /// measuring when it says no: it has then made every value unknown. So
    /// it does, whatever it answers, when no [`Meters::refresh`] came for
    /// [`STALE_MS`]: ask it on time even while the measuring is held up.
    pub fn watched(&mut self, device: &mut Device, now_ms: u64) -> bool {
        if self.asked.swap(false, Ordering::Relaxed) {
            self.asked_until = Some(now_ms.saturating_add(ASKED_KEEPS_MS));
        }
        let asked = self.asked_until.is_some_and(|t| now_ms < t);
        if !asked {
            self.asked_until = None;
        }
        let told = device.notifications_on();
        let sensors = told
            && self
                .groups
                .iter()
                .flat_map(|g| g.pairs.iter().flatten())
                .any(|p| device.subscribed(p.peak.ono()) || device.subscribed(p.rms.ono()));
        let lists = told && self.groups.iter().any(|g| device.subscribed(g.list.ono()));
        self.sensors_wanted = asked || sensors;
        let watched = self.sensors_wanted || lists;
        let stale = self
            .refreshed
            .is_some_and(|t| now_ms.saturating_sub(t) >= STALE_MS);
        if (self.was_watched && !watched) || stale {
            self.forget(device, now_ms);
        }
        self.was_watched = watched;
        watched
    }

    /// Makes every value unknown.
    fn forget(&mut self, device: &mut Device, now_ms: u64) {
        self.refreshed = None;
        self.forget_sensors(device, now_ms);
        for group in &self.groups {
            device.with(group.list, |o, cx| o.observe(cx, core::iter::empty()));
        }
    }

    fn forget_sensors(&mut self, device: &mut Device, now_ms: u64) {
        if !core::mem::take(&mut self.sensors_set) {
            return;
        }
        for pair in self.groups.iter().flat_map(|g| g.pairs.iter().flatten()) {
            for sensor in [pair.peak, pair.rms] {
                device.with(sensor, |s, cx| {
                    s.set_measured(cx, now_ms, OcaSensorReadingState::Unknown, f32::NAN);
                });
            }
        }
    }

    /// Takes what was measured up to `now_ms`: adds sensors for new
    /// channels, tells each list to its subscribers, once each, and sets the
    /// sensors when somebody wants one of them. Call it every [`PERIOD_MS`]
    /// while watched; and once with nothing measured
    /// ([`MeterFrame::unmeasured`]) when the channels change while nobody
    /// watches.
    ///
    /// # Errors
    ///
    /// An [`AddError`] when a sensor cannot be added (no object number
    /// left): nothing is told then.
    pub fn refresh(
        &mut self,
        device: &mut Device,
        now_ms: u64,
        frame: &MeterFrame,
    ) -> Result<(), AddError> {
        let one = |v: &[Option<Level>]| alloc::vec![v.to_vec()];
        let now: [Vec<Vec<Option<Level>>>; 4] = [
            one(&frame.inputs),
            one(&frame.outputs),
            one(&frame.receives),
            frame.sends.clone(),
        ];
        for (g, channels) in now.iter().enumerate() {
            self.fit(device, g, channels)?;
        }
        if self.sensors_wanted {
            self.set_sensors(device, now_ms, &now);
        } else {
            self.forget_sensors(device, now_ms);
        }
        self.refreshed = Some(now_ms);
        for (group, channels) in self.groups.iter().zip(&now) {
            device.with(group.list, |o, cx| {
                o.observe(cx, channels.iter().flatten().flat_map(|l| values(*l)));
            });
        }
        Ok(())
    }

    /// Sets every sensor to `now`, by group.
    fn set_sensors(
        &mut self,
        device: &mut Device,
        now_ms: u64,
        now: &[Vec<Vec<Option<Level>>>; 4],
    ) {
        self.sensors_set = true;
        let interval = (self.sensors * 1000 / SENSOR_CHANGES_PER_S).max(PERIOD_MS);
        for (group, channels) in self.groups.iter().zip(now) {
            for (i, pairs) in group.pairs.iter().enumerate() {
                for (ch, pair) in pairs.iter().enumerate() {
                    let l = channels.get(i).and_then(|c| c.get(ch)).copied().flatten();
                    let mut set = |h: Handle<AudioLevelSensor>, db: Option<f32>, max: f32| {
                        let state = state_of(db, max);
                        device.with(h, |s, cx| {
                            s.set_min_interval(interval);
                            s.set_measured(cx, now_ms, state, db.unwrap_or(f32::NAN).max(MIN_DBFS));
                        });
                    };
                    set(pair.peak, l.map(|l| l.peak_db), CLIP_DBFS);
                    // A full-scale square wave's RMS is full scale, and no fault of its own.
                    set(pair.rms, l.map(|l| l.rms_db), f32::MIN_POSITIVE);
                }
            }
        }
    }

    /// Makes group `g` observe `channels`' channels.
    fn fit(
        &mut self,
        device: &mut Device,
        g: usize,
        channels: &[Vec<Option<Level>>],
    ) -> Result<(), AddError> {
        let shape: Vec<usize> = channels.iter().map(Vec::len).collect();
        if self.groups[g].shape == shape {
            return Ok(());
        }
        for (i, &n) in shape.iter().enumerate() {
            if self.groups[g].pairs.len() <= i {
                self.groups[g].pairs.push(Vec::new());
            }
            for ch in self.groups[g].pairs[i].len()..n {
                let name = channel_role(g, i, ch);
                let mut add = |what: &str, law| {
                    let role = format!("{name} {what}");
                    let sensor = AudioLevelSensor::new(role.as_str(), MIN_DBFS..=MAX_DBFS)
                        .with_law(law)
                        .with_state(OcaSensorReadingState::Unknown)
                        .with_asked(self.asked.clone())
                        .read_only();
                    let sensor = device.add(self.block, &role, sensor)?;
                    device.set_lockable(sensor.ono(), false);
                    Ok::<_, AddError>(sensor)
                };
                let peak = add("Peak", OcaLevelMeterLaw::Peak)?;
                let rms = add("RMS", OcaLevelMeterLaw::RMS)?;
                self.groups[g].pairs[i].push(Pair { peak, rms });
                self.sensors += 2;
            }
        }
        let group = &mut self.groups[g];
        let observed = group
            .pairs
            .iter()
            .zip(&shape)
            .flat_map(|(pairs, &n)| pairs[..n].iter())
            .flat_map(|p| [p.peak.ono(), p.rms.ono()])
            .map(|o_no| OcaProperty {
                o_no,
                descriptor: OcaPropertyDescriptor {
                    property_id: oca_level_sensor::PROP_READING.into(),
                    base_data_type: OcaBaseDataType::OcaFloat32,
                    getter_method_id: oca_level_sensor::GET_READING.into(),
                    setter_method_id: MethodId { level: 0, index: 0 }.into(),
                },
            })
            .collect();
        device.with(group.list, |o, cx| o.set_observed(cx, observed));
        group.shape = shape;
        Ok(())
    }
}
