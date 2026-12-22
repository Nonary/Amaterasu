//! Per-connection Windows synthetic pointer devices. Resolve the optional
//! touch API at runtime so a missing provider cannot break ordinary input.
#![allow(unsafe_code)]
use crate::capture::CaptureOutput;
use crate::client::pointer::{CONTACTS, Contact, Output, Phase, Tool};
use std::{io, sync::OnceLock};
use vibeshine_sdk::logging::Logger;
use windows_sys::Win32::{
    Foundation::{POINT, RECT},
    System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
    UI::{
        Controls::{
            HSYNTHETICPOINTERDEVICE, POINTER_FEEDBACK_NONE, POINTER_TYPE_INFO, POINTER_TYPE_INFO_0,
        },
        Input::Pointer::*,
        WindowsAndMessaging::*,
    },
};

type Create = unsafe extern "system" fn(i32, u32, i32) -> HSYNTHETICPOINTERDEVICE;
type Inject =
    unsafe extern "system" fn(HSYNTHETICPOINTERDEVICE, *const POINTER_TYPE_INFO, u32) -> i32;
type Destroy = unsafe extern "system" fn(HSYNTHETICPOINTERDEVICE);
struct Functions {
    create: Create,
    inject: Inject,
    destroy: Destroy,
}

fn functions() -> Option<&'static Functions> {
    static API: OnceLock<Option<Functions>> = OnceLock::new();
    API.get_or_init(|| {
        // SAFETY: user32 is a statically imported module of this process.
        // The three exact export names and signatures are from WinUser.h.
        unsafe {
            let module = GetModuleHandleW(windows_sys::core::w!("user32.dll"));
            if module.is_null() {
                return None;
            }
            let create = GetProcAddress(module, c"CreateSyntheticPointerDevice".as_ptr().cast())?;
            let inject = GetProcAddress(module, c"InjectSyntheticPointerInput".as_ptr().cast())?;
            let destroy = GetProcAddress(module, c"DestroySyntheticPointerDevice".as_ptr().cast())?;
            type Raw = unsafe extern "system" fn() -> isize;
            Some(Functions {
                create: std::mem::transmute::<Raw, Create>(create),
                inject: std::mem::transmute::<Raw, Inject>(inject),
                destroy: std::mem::transmute::<Raw, Destroy>(destroy),
            })
        }
    })
    .as_ref()
}

pub(super) fn available() -> bool {
    functions().is_some()
}

struct Device {
    // Created, accessed and retired on the same provider helper thread.
    handle: usize,
    api: &'static Functions,
}

impl Device {
    fn open(kind: i32) -> io::Result<Self> {
        let api = functions().ok_or(io::ErrorKind::Unsupported)?;
        let count = if kind == PT_TOUCH { CONTACTS as u32 } else { 1 };
        // SAFETY: the device type and its nonzero maximum contact count agree.
        let handle = unsafe { (api.create)(kind, count, POINTER_FEEDBACK_NONE) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            handle: handle as usize,
            api,
        })
    }

    fn send(&self, frame: &[POINTER_TYPE_INFO]) -> io::Result<()> {
        // SAFETY: this device owns the live handle and the complete array of
        // correctly tagged touch or pen records remains live through the call.
        if unsafe { (self.api.inject)(self.handle as _, frame.as_ptr(), frame.len() as u32) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: the helper destroys its own successful creation exactly once.
        unsafe { (self.api.destroy)(self.handle as _) }
    }
}

pub(super) struct Desktop {
    logger: Logger,
    monitor: Option<CaptureOutput>,
    touch: Option<Device>,
    pen: Option<Device>,
}

#[derive(Clone, Copy)]
struct Bounds([i32; 4]);

impl Bounds {
    fn point(self, x: u16, y: u16) -> POINT {
        let [left, top, right, bottom] = self.0;
        let axis = |value: u16, start: i32, end: i32| {
            start + ((i64::from(end - start - 1) * i64::from(value) + 32767) / 65535) as i32
        };
        POINT {
            x: axis(x, left, right),
            y: axis(y, top, bottom),
        }
    }

    fn record(self, index: usize, contact: Contact, phase: Phase) -> POINTER_TYPE_INFO {
        let sample = contact.sample;
        let touch = matches!(contact.tool, Tool::Touch(_));
        let kind = if touch { PT_TOUCH } else { PT_PEN };
        let touching = contact.touching && !phase.ends();
        let mut flags = match phase {
            Phase::Down => POINTER_FLAG_DOWN,
            Phase::Up => POINTER_FLAG_UP,
            Phase::Cancel | Phase::CancelAll => {
                POINTER_FLAG_CANCELED
                    | if contact.touching {
                        POINTER_FLAG_UP
                    } else {
                        POINTER_FLAG_UPDATE
                    }
            }
            _ => POINTER_FLAG_UPDATE,
        };
        if !phase.ends() {
            flags |= POINTER_FLAG_INRANGE;
        }
        if touching {
            flags |= POINTER_FLAG_INCONTACT;
        }
        let point = self.point(sample.x, sample.y);
        let info = POINTER_INFO {
            pointerType: kind,
            pointerId: index as u32,
            pointerFlags: flags,
            ptPixelLocation: point,
            ..Default::default()
        };
        let pressure = (u32::from(sample.pressure) * 1024 + 32767) / 65535;
        let data = match contact.tool {
            Tool::Touch(_) => {
                let mut fields = POINTER_TOUCH_INFO {
                    pointerInfo: info,
                    ..Default::default()
                };
                if touching && pressure != 0 {
                    fields.touchMask |= TOUCH_MASK_PRESSURE;
                    fields.pressure = pressure;
                }
                if let Some(angle) = sample.rotation {
                    fields.touchMask |= TOUCH_MASK_ORIENTATION;
                    fields.orientation = u32::from(angle);
                }
                if touching && sample.major != 0 {
                    let [left, top, right, bottom] = self.0;
                    let angle = f64::from(sample.rotation.unwrap_or(0)).to_radians();
                    let major = f64::from(sample.major);
                    let minor = if sample.minor == 0 {
                        major
                    } else {
                        f64::from(sample.minor)
                    };
                    let radius = |size: i32, sin: f64, cos: f64| {
                        (f64::from(size) * (sin * major).hypot(cos * minor) / 131070.)
                            .round()
                            .max(1.) as i32
                    };
                    let (s, c) = angle.sin_cos();
                    let dx = radius(right - left, s, c);
                    let dy = radius(bottom - top, c, s);
                    fields.touchMask |= TOUCH_MASK_CONTACTAREA;
                    fields.rcContact = RECT {
                        left: point.x.saturating_sub(dx).max(left),
                        top: point.y.saturating_sub(dy).max(top),
                        right: point.x.saturating_add(dx).min(right),
                        bottom: point.y.saturating_add(dy).min(bottom),
                    };
                }
                POINTER_TYPE_INFO_0 { touchInfo: fields }
            }
            Tool::Pen { eraser, buttons } => {
                let mut fields = POINTER_PEN_INFO {
                    pointerInfo: info,
                    ..Default::default()
                };
                if eraser {
                    fields.penFlags |= PEN_FLAG_ERASER;
                }
                if buttons != 0 {
                    fields.penFlags |= PEN_FLAG_BARREL;
                }
                if touching && pressure != 0 {
                    fields.penMask |= PEN_MASK_PRESSURE;
                    fields.pressure = pressure;
                }
                if let Some(angle) = sample.rotation {
                    fields.penMask |= PEN_MASK_ROTATION;
                    fields.rotation = u32::from(angle);
                }
                if let Some([x, y]) = sample.tilt_axes() {
                    fields.penMask |= PEN_MASK_TILT_X | PEN_MASK_TILT_Y;
                    fields.tiltX = x;
                    fields.tiltY = y;
                }
                POINTER_TYPE_INFO_0 { penInfo: fields }
            }
        };
        POINTER_TYPE_INFO {
            r#type: kind,
            Anonymous: data,
        }
    }
}

impl Desktop {
    pub(super) fn new(logger: Logger, monitor: Option<CaptureOutput>) -> Self {
        Self {
            logger,
            monitor,
            touch: None,
            pen: None,
        }
    }
    fn bounds(&self) -> io::Result<Bounds> {
        CaptureOutput::pointer_bounds(self.monitor.as_ref(), &self.logger)
            .map(Bounds)
            .map_err(io::Error::other)
    }
}

impl Output for Desktop {
    fn position(&mut self, x: u16, y: u16) -> io::Result<()> {
        let point = self.bounds()?.point(x, y);
        // SAFETY: the position is within the verified output rectangle.
        if unsafe { SetCursorPos(point.x, point.y) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    fn frame(
        &mut self,
        contacts: &[Option<Contact>],
        changed: usize,
        phase: Phase,
    ) -> io::Result<()> {
        let bounds = self.bounds()?;
        let mut records = [POINTER_TYPE_INFO::default(); CONTACTS];
        let mut count = 0;
        for (index, contact) in contacts.iter().enumerate() {
            if let Some(c) = contact {
                records[count] = bounds.record(
                    index,
                    *c,
                    if index == changed { phase } else { Phase::Move },
                );
                count += 1;
            }
        }
        let kind = records[0].r#type;
        let device = if kind == PT_TOUCH {
            &mut self.touch
        } else {
            &mut self.pen
        };
        if device.is_none() {
            *device = Some(Device::open(kind)?);
        }
        device
            .as_ref()
            .expect("initialized pointer")
            .send(&records[..count])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::pointer::Sample;

    #[test]
    #[ignore = "moves the cursor and requires an isolated Windows desktop"]
    fn plain_moonlight_absolute_mouse_moves_the_pinned_desktop_cursor() {
        use crate::moonlight::{
            extensions::Bindings,
            input::{InputPacket, decode_for_client},
            tests::{reserve_desktop, sessions_fixture},
        };
        use std::{
            sync::atomic::Ordering,
            time::{Duration, Instant},
        };
        use vibeshine_sdk::lifecycle::ProviderScope;

        let (_db, pairing) = crate::tests::moonlight_pairing_fixture();
        let (sessions, _) = sessions_fixture();
        reserve_desktop(&sessions, &pairing)
            .unwrap_or_else(|_| panic!("launch refused"))
            .sent();
        let client = sessions.lock().as_ref().unwrap().extension.clone().unwrap();
        assert!(!client.client.profile.active);
        client.connected.store(true, Ordering::Release);
        let logger = Logger::stderr("absolute-mouse-test");
        let selected = CaptureOutput::select(None, &logger).unwrap();
        let bounds = Bounds(CaptureOutput::pointer_bounds(Some(&selected), &logger).unwrap());
        *client.pointers.output.lock().unwrap() = Some(selected);
        let mut bindings = Bindings::default();
        bindings.client = Some(client.clone());
        let mut scope = ProviderScope::new(logger.clone());
        let _hooks = bindings.input(&scope.context(), None);
        scope.started();
        for (x, y) in [(1, 2), (3, 1)] {
            let packet = [0, 0, 0, 14, 5, 0, 0, 0, 0, x, 0, y, 0, 0, 0, 4, 0, 4];
            let InputPacket::Direct(event) = decode_for_client(&packet, Some(&client)) else {
                panic!("absolute position was not routed");
            };
            client.pointers.submit(&client, event, &logger);
            let expected = bounds.point((u16::from(x) * 16384).min(49151), u16::from(y) * 16384);
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                let mut point = POINT::default();
                // SAFETY: the writable point lives until GetCursorPos returns.
                assert_ne!(unsafe { GetCursorPos(&mut point) }, 0);
                if (point.x, point.y) == (expected.x, expected.y) {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "expected ({}, {}), got ({}, {})",
                    expected.x,
                    expected.y,
                    point.x,
                    point.y
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        scope.finish();
    }

    #[test]
    fn apollo_windows_contact_records_target_the_pinned_monitor() {
        let display = Bounds([-1920, -1080, 0, 0]);
        let origin = display.point(0, 0);
        assert_eq!((origin.x, origin.y), (-1920, -1080));
        let sample = Sample {
            x: u16::MAX,
            y: u16::MAX,
            pressure: 32768,
            tilt: Some(45),
            rotation: Some(90),
            major: 2000,
            minor: 1000,
        };
        let contact = Contact {
            tool: Tool::Touch(12345),
            sample,
            touching: true,
        };
        let down = display.record(3, contact, Phase::Down);
        assert_eq!(down.r#type, PT_TOUCH);
        // SAFETY: the record tag above selects the active union member.
        let down = unsafe { down.Anonymous.touchInfo };
        assert_eq!(down.pointerInfo.pointerId, 3);
        assert_eq!(down.pointerInfo.ptPixelLocation.x, -1);
        assert_eq!(down.pointerInfo.ptPixelLocation.y, -1);
        assert_eq!(down.pressure, 512);
        assert_eq!(down.rcContact.right, 0);
        assert_eq!(
            down.pointerInfo.pointerFlags,
            POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_DOWN
        );
        // SAFETY: same touch record, now cancelled.
        let cancel = unsafe {
            display
                .record(3, contact, Phase::Cancel)
                .Anonymous
                .touchInfo
        };
        assert_eq!(
            cancel.pointerInfo.pointerFlags,
            POINTER_FLAG_UP | POINTER_FLAG_CANCELED
        );
        let pen = display.record(
            0,
            Contact {
                tool: Tool::Pen {
                    eraser: true,
                    buttons: 2,
                },
                ..contact
            },
            Phase::Move,
        );
        assert_eq!(pen.r#type, PT_PEN);
        // SAFETY: the pen record tag above selects the active union member.
        let pen = unsafe { pen.Anonymous.penInfo };
        assert_eq!(pen.penFlags, PEN_FLAG_BARREL | PEN_FLAG_ERASER);
        assert_eq!((pen.tiltX, pen.tiltY, pen.pressure), (-45, 0, 512));
    }
}
