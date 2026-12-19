// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The firmware manager (object 3) behind a [`FirmwareHost`]: component
//! versions for every device, and Active Updating (AES70-1-2024 29.3.1) as
//! a fully transaction-based update (29.1 item 1) for a device that writes
//! its own images.
//!
//! The manager keeps the order of the process, the bounds of what a
//! controller sends, the session that runs it, and the generic checks of
//! the image: before the host is asked to verify, the [`ImageHeader`] at
//! the start of the image must read (magic, header version), name the
//! device's model code ([`FirmwareHost::model_code`]) and the component
//! begun, and the bytes written must be the header and exactly the body
//! length it states. The host keeps the images: it writes only the slot
//! that is not running, checks the body's SHA-256 against the header and
//! the signature ([`FirmwareHost::verify`]), and at the end of the process
//! reboots into the new slot on trial (the slot is confirmed by the new
//! image itself, after it has booted and answers on its own listener, or
//! the boot loader returns to the old one; the boot loader checks the
//! signature again). Nothing here touches flash or checks a signature.
//!
//! The manager checks the header (magic, version, model code, component)
//! as soon as its 60 bytes have arrived, before the host is given the chunk
//! that completes it: a bad header stops the stream at once with
//! `ProcessingFailed`, and every later chunk is refused the same way.
//!
//! An update belongs to the session that started it: another session's
//! step is `InvalidRequest` (its `StartUpdateProcess` too) until the owner
//! ends it or its session closes, which abandons it. (Provisional.)
//!
//! The order a controller follows: `StartUpdateProcess`, then per component
//! `BeginActiveImageUpdate`, `AddImageData` as often as needed (consecutive
//! IDs from the first one given, each chunk at most
//! [`FirmwareManager::max_chunk`] bytes), `VerifyImage` with the signature,
//! `EndActiveImageUpdate`, then `EndUpdateProcess`. A step out of that
//! order is `InvalidRequest`. Every step but the versions is refused with
//! `Locked` while [`FirmwareHost::locked`] says the device lock is on, and
//! answers `NotImplemented` for a hosted program, whose operating system
//! updates it ([`FirmwareHost::hosted`]). Passive updating (29.3.2) is not
//! offered: `BeginPassiveComponentUpdate` answers `NotImplemented`.

use crate::generated::{OcaFirmwareManager, OcaManager, OcaRoot};
use crate::{impl_object, Context, SessionId};
use alloc::boxed::Box;
use alloc::vec::Vec;
use anyway_control_model::{OcaBlob, OcaComponent, OcaStatus, OcaVersion};

/// The largest `AddImageData` chunk taken by default, in bytes: 8 KiB
/// (Provisional; the session's PDU limit less overhead bounds it too).
pub const DEFAULT_MAX_CHUNK: usize = 8 * 1024;

/// The component number of a device's main image or program (the model's
/// `OcaComponent` 0 is the boot loader; numbers from 1 are the maker's).
/// (Provisional.)
pub const MAIN_IMAGE: u16 = 1;

/// One component's version, as the host gives it: major, minor, build and
/// the component number (0 the boot loader, [`MAIN_IMAGE`] the main image).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComponentVersion {
    pub component: u16,
    pub major: u32,
    pub minor: u32,
    pub build: u32,
}

impl ComponentVersion {
    /// Version `major.minor.build` of component `component`.
    pub const fn new(component: u16, major: u32, minor: u32, build: u32) -> ComponentVersion {
        ComponentVersion {
            component,
            major,
            minor,
            build,
        }
    }
}

impl From<ComponentVersion> for OcaVersion {
    fn from(v: ComponentVersion) -> OcaVersion {
        OcaVersion {
            major: v.major,
            minor: v.minor,
            build: v.build,
            component: OcaComponent::try_from(v.component).unwrap_or(OcaComponent::BootLoader),
        }
    }
}

/// What the firmware manager asks of the device: its versions, its lock,
/// and the update itself. Every update method's `Err` is the status the
/// controller is answered; the manager's state does not move on an error
/// (a failed `verify` leaves the component open, to be sent again or ended
/// by a new `StartUpdateProcess`). Called while the device handles a
/// command: write to a buffer or a queue, do not block on slow flash.
pub trait FirmwareHost: Send + 'static {
    /// The versions of the components, at least the main image or program.
    fn versions(&self) -> Vec<ComponentVersion>;

    /// The model code an image's header must carry to be taken (the
    /// [`ImageHeader::model_code`] of this product). The default, four
    /// zero bytes, takes no image of a real product.
    fn model_code(&self) -> [u8; 4] {
        [0; 4]
    }

    /// Whether the device lock is on: every update step is then refused
    /// with `Locked` (AES70-1-2024 29 item 2 points to clause 25).
    fn locked(&self) -> bool {
        false
    }

    /// Whether the device is a hosted program, updated by its operating
    /// system: the update steps then answer `NotImplemented`.
    fn hosted(&self) -> bool {
        false
    }

    /// The process starts (any earlier one is abandoned first).
    fn start(&mut self) -> Result<(), OcaStatus> {
        Err(OcaStatus::NotImplemented)
    }

    /// Component `component` is to be written to the slot not running.
    fn begin(&mut self, component: u16) -> Result<(), OcaStatus> {
        let _ = component;
        Err(OcaStatus::NotImplemented)
    }

    /// The next chunk of the open component's image, at byte `offset`.
    fn write(&mut self, offset: u64, data: &[u8]) -> Result<(), OcaStatus> {
        let _ = (offset, data);
        Err(OcaStatus::NotImplemented)
    }

    /// Checks the image written (header and body, as the manager checked
    /// their shape) against `signature`, a signature over the whole image,
    /// header included, and the body against the header's SHA-256. The
    /// signature is taken when it is by the release key, or by an owner's
    /// key that was enrolled on the unit itself after a press on it (the
    /// owner may run their own firmware; an owner key is never enrolled
    /// from the network alone). The press opens the owner-install window
    /// for 30 s (state bit 6), and a factory reset clears the enrolled key,
    /// so a new owner presses again. An image taken by an owner's key runs as
    /// unofficial firmware, which the device announces and shows (the
    /// device core's state bit 5). Anything else is `ProcessingFailed`.
    fn verify(&mut self, signature: &[u8]) -> Result<(), OcaStatus> {
        let _ = signature;
        Err(OcaStatus::NotImplemented)
    }

    /// The open component is complete and verified.
    fn finish(&mut self) -> Result<(), OcaStatus> {
        Ok(())
    }

    /// The process ends: the host reboots into the new slot on trial, after
    /// the answer is sent.
    fn end(&mut self) -> Result<(), OcaStatus> {
        Err(OcaStatus::NotImplemented)
    }

    /// The process was abandoned (a new start while one was open).
    fn abandon(&mut self) {}
}

/// Where the process stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Idle,
    /// Started; no component open.
    Started,
    /// A component open: the component, the next chunk ID expected (None
    /// before the first), the bytes written, whether it verified.
    Open {
        component: u16,
        next_id: Option<u32>,
        written: u64,
        verified: bool,
    },
}

/// The ready-made `OcaFirmwareManager`, added at
/// `object_numbers::FIRMWARE_MANAGER` with
/// [`Device::add_at`](crate::Device::add_at): see the [module docs](self).
pub struct FirmwareManager {
    host: Box<dyn FirmwareHost>,
    step: Step,
    max_chunk: usize,
    /// The session that started the process (None: local code).
    owner: Option<SessionId>,
    /// The image's first [`IMAGE_HEADER_LEN`] bytes, as written.
    head: Vec<u8>,
}

impl core::fmt::Debug for FirmwareManager {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FirmwareManager")
            .field("step", &self.step)
            .field("max_chunk", &self.max_chunk)
            .finish_non_exhaustive()
    }
}

impl FirmwareManager {
    /// A firmware manager over `host`, taking chunks of at most
    /// [`DEFAULT_MAX_CHUNK`] bytes.
    pub fn new(host: impl FirmwareHost) -> FirmwareManager {
        FirmwareManager {
            host: Box::new(host),
            step: Step::Idle,
            max_chunk: DEFAULT_MAX_CHUNK,
            owner: None,
            head: Vec::new(),
        }
    }

    /// The same manager, taking chunks of at most `bytes` (at least 1).
    pub fn with_max_chunk(mut self, bytes: usize) -> FirmwareManager {
        self.max_chunk = bytes.max(1);
        self
    }

    /// The largest chunk `AddImageData` takes.
    pub fn max_chunk(&self) -> usize {
        self.max_chunk
    }

    /// Whether an update process is under way.
    pub fn updating(&self) -> bool {
        self.step != Step::Idle
    }

    /// The host, to reach its own state (a test, a local update).
    pub fn host_mut(&mut self) -> &mut dyn FirmwareHost {
        &mut *self.host
    }

    /// Refuses an update step while locked, for a hosted program, or from
    /// a session that does not own the open process.
    fn may_update(&self, cx: &Context<'_>) -> Result<(), OcaStatus> {
        if self.host.hosted() {
            return Err(OcaStatus::NotImplemented);
        }
        if self.host.locked() {
            return Err(OcaStatus::Locked);
        }
        if self.step != Step::Idle && self.owner != cx.session() {
            return Err(OcaStatus::InvalidRequest);
        }
        Ok(())
    }

    /// The session that runs the open process, if any.
    pub fn owner(&self) -> Option<SessionId> {
        self.owner.filter(|_| self.updating())
    }

    /// Session `s` closed: a process it owned is abandoned. The device
    /// calls this for its firmware manager when any session ends.
    pub fn session_closed(&mut self, s: SessionId) {
        if self.updating() && self.owner == Some(s) {
            self.abandon();
        }
    }

    /// Abandons an open process.
    fn abandon(&mut self) {
        if self.step != Step::Idle {
            self.host.abandon();
        }
        self.step = Step::Idle;
        self.owner = None;
        self.head.clear();
    }

    /// The generic checks of the image written, before the host's.
    fn check_image(&self, component: u16, written: u64) -> Result<(), OcaStatus> {
        let header = ImageHeader::parse(&self.head).map_err(|_| OcaStatus::ProcessingFailed)?;
        if header.model_code != self.host.model_code()
            || header.version.component != component
            || written != IMAGE_HEADER_LEN as u64 + u64::from(header.length)
        {
            return Err(OcaStatus::ProcessingFailed);
        }
        Ok(())
    }
}

impl OcaRoot for FirmwareManager {}
impl OcaManager for FirmwareManager {}

impl OcaFirmwareManager for FirmwareManager {
    fn get_component_versions(
        &mut self,
        _cx: &mut Context<'_>,
    ) -> Result<Vec<OcaVersion>, OcaStatus> {
        Ok(self.host.versions().into_iter().map(Into::into).collect())
    }

    fn start_update_process(&mut self, cx: &mut Context<'_>) -> Result<(), OcaStatus> {
        self.may_update(cx)?;
        self.abandon();
        self.host.start()?;
        self.step = Step::Started;
        self.owner = cx.session();
        Ok(())
    }

    fn begin_active_image_update(
        &mut self,
        cx: &mut Context<'_>,
        component: OcaComponent,
    ) -> Result<(), OcaStatus> {
        self.may_update(cx)?;
        if self.step != Step::Started {
            return Err(OcaStatus::InvalidRequest);
        }
        self.host.begin(component.value())?;
        self.head.clear();
        self.step = Step::Open {
            component: component.value(),
            next_id: None,
            written: 0,
            verified: false,
        };
        Ok(())
    }

    fn add_image_data(
        &mut self,
        cx: &mut Context<'_>,
        id: u32,
        image_data: OcaBlob,
    ) -> Result<(), OcaStatus> {
        self.may_update(cx)?;
        let Step::Open {
            component,
            next_id,
            written,
            verified: false,
        } = self.step
        else {
            return Err(OcaStatus::InvalidRequest);
        };
        if next_id.is_some_and(|next| next != id) {
            return Err(OcaStatus::InvalidRequest);
        }
        if image_data.is_empty() || image_data.len() > self.max_chunk {
            return Err(OcaStatus::ParameterOutOfRange);
        }
        // The header, once its 60 bytes are in (this chunk's included), is
        // checked before the host sees the chunk: a bad one stops the
        // stream at once (ProcessingFailed), and a chunk past the length
        // it states is refused.
        let room = IMAGE_HEADER_LEN.saturating_sub(self.head.len());
        let mut head = self.head.clone();
        head.extend_from_slice(&image_data[..room.min(image_data.len())]);
        if head.len() == IMAGE_HEADER_LEN {
            let h = ImageHeader::parse(&head).map_err(|_| OcaStatus::ProcessingFailed)?;
            if h.model_code != self.host.model_code() || h.version.component != component {
                return Err(OcaStatus::ProcessingFailed);
            }
            let end = IMAGE_HEADER_LEN as u64 + u64::from(h.length);
            if written + image_data.len() as u64 > end {
                return Err(OcaStatus::ParameterOutOfRange);
            }
        }
        self.host.write(written, &image_data)?;
        self.head = head;
        self.step = Step::Open {
            component,
            next_id: Some(id.wrapping_add(1)),
            written: written + image_data.len() as u64,
            verified: false,
        };
        Ok(())
    }

    fn verify_image(
        &mut self,
        cx: &mut Context<'_>,
        verify_data: OcaBlob,
    ) -> Result<(), OcaStatus> {
        self.may_update(cx)?;
        let Step::Open {
            component,
            next_id,
            written,
            ..
        } = self.step
        else {
            return Err(OcaStatus::InvalidRequest);
        };
        if written == 0 {
            return Err(OcaStatus::InvalidRequest);
        }
        self.check_image(component, written)?;
        self.host.verify(&verify_data)?;
        self.step = Step::Open {
            component,
            next_id,
            written,
            verified: true,
        };
        Ok(())
    }

    fn end_active_image_update(&mut self, cx: &mut Context<'_>) -> Result<(), OcaStatus> {
        self.may_update(cx)?;
        let Step::Open { verified: true, .. } = self.step else {
            return Err(OcaStatus::InvalidRequest);
        };
        self.host.finish()?;
        self.step = Step::Started;
        Ok(())
    }

    fn end_update_process(&mut self, cx: &mut Context<'_>) -> Result<(), OcaStatus> {
        self.may_update(cx)?;
        if self.step != Step::Started {
            return Err(OcaStatus::InvalidRequest);
        }
        self.host.end()?;
        self.step = Step::Idle;
        self.owner = None;
        self.head.clear();
        Ok(())
    }
}

impl_object!(
    FirmwareManager,
    OcaFirmwareManager,
    anyway_control_model::OCA_FIRMWARE_MANAGER
);

/// The magic of an Anyway firmware image's header.
pub const IMAGE_MAGIC: [u8; 4] = *b"AWFW";
/// The header version [`ImageHeader`] reads and writes.
pub const IMAGE_HEADER_VERSION: u16 = 1;
/// The header's length in bytes.
pub const IMAGE_HEADER_LEN: usize = 60;

/// The header of an Anyway firmware image (Provisional): magic `AWFW`,
/// header version (u16), model code (4 bytes), component (u16), version
/// (major, minor, build: u32 each), the body's length (u32) and the
/// SHA-256 of the body (32 bytes), all big-endian, [`IMAGE_HEADER_LEN`]
/// bytes. `VerifyImage`'s data is the signature over the whole image,
/// header included, by the release key or an enrolled owner key; checking
/// it, and the digest, is the host's ([`FirmwareHost::verify`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageHeader {
    pub model_code: [u8; 4],
    pub version: ComponentVersion,
    pub length: u32,
    pub digest: [u8; 32],
}

/// Why an image header did not read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum HeaderError {
    /// Fewer than [`IMAGE_HEADER_LEN`] bytes.
    Short,
    /// Not `AWFW`.
    Magic,
    /// A header version this crate does not read.
    Version(u16),
}

impl ImageHeader {
    /// The header as bytes.
    pub fn to_bytes(&self) -> [u8; IMAGE_HEADER_LEN] {
        let mut b = [0u8; IMAGE_HEADER_LEN];
        b[0..4].copy_from_slice(&IMAGE_MAGIC);
        b[4..6].copy_from_slice(&IMAGE_HEADER_VERSION.to_be_bytes());
        b[6..10].copy_from_slice(&self.model_code);
        b[10..12].copy_from_slice(&self.version.component.to_be_bytes());
        b[12..16].copy_from_slice(&self.version.major.to_be_bytes());
        b[16..20].copy_from_slice(&self.version.minor.to_be_bytes());
        b[20..24].copy_from_slice(&self.version.build.to_be_bytes());
        b[24..28].copy_from_slice(&self.length.to_be_bytes());
        b[28..60].copy_from_slice(&self.digest);
        b
    }

    /// Reads the header at the start of `bytes`.
    pub fn parse(bytes: &[u8]) -> Result<ImageHeader, HeaderError> {
        let b = bytes.get(..IMAGE_HEADER_LEN).ok_or(HeaderError::Short)?;
        if b[0..4] != IMAGE_MAGIC {
            return Err(HeaderError::Magic);
        }
        let hv = u16::from_be_bytes([b[4], b[5]]);
        if hv != IMAGE_HEADER_VERSION {
            return Err(HeaderError::Version(hv));
        }
        let u32_at = |i: usize| u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let mut model_code = [0u8; 4];
        model_code.copy_from_slice(&b[6..10]);
        let mut digest = [0u8; 32];
        digest.copy_from_slice(&b[28..60]);
        Ok(ImageHeader {
            model_code,
            version: ComponentVersion {
                component: u16::from_be_bytes([b[10], b[11]]),
                major: u32_at(12),
                minor: u32_at(16),
                build: u32_at(20),
            },
            length: u32_at(24),
            digest,
        })
    }
}
