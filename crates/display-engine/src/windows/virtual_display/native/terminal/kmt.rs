//! Isolated remote HDR activation for Windows builds that commit an HDR
//! target but leave the desktop source in 8-bit mode. No console path.
#![allow(unsafe_code)]
use super::{Binding, Remote, RemoteLayout};
use std::{
    io::{self, Read},
    os::windows::io::{FromRawHandle, OwnedHandle},
    time::{Duration, Instant},
};
use windows::{
    Wdk::Graphics::Direct3D::*,
    Win32::{
        Foundation::{HANDLE, HMODULE, NTSTATUS},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::*,
            Dxgi::{Common::*, *},
        },
        System::Threading::GetCurrentProcess,
    },
    core::{Interface, PCWSTR},
};

type Result<T> = std::result::Result<T, &'static str>;

/// A fresh process confines source ownership and any wedged graphics calls.
/// The only accepted input describes the already selected remote output.
/// The display service never launches this program or gives it privileges.
pub fn run() -> Result<()> {
    let mut expected = [0u8; 44];
    io::stdin()
        .read_exact(&mut expected)
        .map_err(|_| "Missing remote display binding")?;
    let seat = super::current_seat()
        .map_err(|_| "Session query failed")?
        .ok_or("Console display excluded")?;
    let remote = Remote::open(seat, RemoteLayout::default(), true)
        .map_err(|_| "Remote service unavailable")?;
    let (state, _, binding) = remote.snapshot().map_err(|_| "Remote monitor missing")?;
    let verify = || {
        remote.snapshot().is_ok_and(|(s, _, b)| {
            s == state && b == binding && super::binding_bytes(seat, s, b) == expected
        })
    };
    if !state.settings.hdr || !verify() {
        return Err("Remote target changed");
    }
    let (ready, active) = crate::windows::native::remote_color(binding.adapter, binding.id)
        .ok_or("No color evidence")?;
    if active {
        return Ok(());
    }
    if !ready {
        return Err("The output is not HDR-enabled and 10-bit");
    }
    activate(binding, state.settings.desktop(), &verify)?;
    // Require HDR after all temporary owners, handles and allocations are gone.
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(550) {
        if verify() && binding.active_hdr() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    Err("The HDR source did not persist")
}

fn ok(status: NTSTATUS) -> Result<()> {
    if status.0 < 0 {
        Err("Windows rejected a remote graphics operation")
    } else {
        Ok(())
    }
}

#[derive(Default)]
struct Resources {
    adapter: u32,
    device: u32,
    opened: u32,
    primary: u32,
    owner: bool,
}

impl Drop for Resources {
    fn drop(&mut self) {
        // SAFETY: All nonzero handles came from this helper's own KMT calls.
        // Continue independent releases even on a lost display. Process exit
        // is the last backstop and this process has no other graphics owners.
        unsafe {
            if self.owner {
                let _ = D3DKMTReleaseProcessVidPnSourceOwners(GetCurrentProcess());
            }
            for id in [self.primary, self.opened] {
                if id != 0 {
                    let _ = D3DKMTDestroyAllocation(&D3DKMT_DESTROYALLOCATION {
                        hDevice: self.device,
                        hResource: id,
                        ..Default::default()
                    });
                }
            }
            if self.device != 0 {
                let _ = D3DKMTDestroyDevice(&D3DKMT_DESTROYDEVICE {
                    hDevice: self.device,
                });
            }
            if self.adapter != 0 {
                let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER {
                    hAdapter: self.adapter,
                });
            }
        }
    }
}

fn activate(b: Binding, mode: crate::Mode, verify: &impl Fn() -> bool) -> Result<()> {
    // SAFETY: All COM interfaces remain owned on this thread through import.
    // No user pixel buffer or external handle is used. The texture descriptor
    // is for the live source dimensions on the exact source adapter.
    unsafe {
        let factory: IDXGIFactory6 = CreateDXGIFactory1().map_err(|_| "DXGI unavailable")?;
        let adapter: IDXGIAdapter = factory
            .EnumAdapterByLuid(b.source)
            .map_err(|_| "Source adapter missing")?;
        let mut device = None;
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
        .map_err(|_| "D3D11 unavailable")?;
        let device = device.ok_or("D3D11 device missing")?;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: mode.width,
            Height: mode.height,
            ArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
            MiscFlags: (D3D11_RESOURCE_MISC_SHARED
                | D3D11_RESOURCE_MISC_SHARED_NTHANDLE
                | D3D11_RESOURCE_MISC_SHARED_DISPLAYABLE
                | D3D11_RESOURCE_MISC_SHARED_EXCLUSIVE_WRITER)
                .0 as u32,
            ..Default::default()
        };
        let mut texture = None;
        device
            .CreateTexture2D(&desc, None, Some(&mut texture))
            .map_err(|_| "FP16 display texture unavailable")?;
        let shared: IDXGIResource1 = texture
            .ok_or("No texture")?
            .cast()
            .map_err(|_| "No shareable resource")?;
        let handle = shared
            .CreateSharedHandle(
                None,
                DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0,
                PCWSTR::null(),
            )
            .map_err(|_| "Texture export failed")?;
        let _handle = OwnedHandle::from_raw_handle(handle.0);
        let mut guard = Resources::default();
        let mut adapter = D3DKMT_OPENADAPTERFROMLUID {
            AdapterLuid: b.source,
            ..Default::default()
        };
        ok(D3DKMTOpenAdapterFromLuid(&mut adapter))?;
        guard.adapter = adapter.hAdapter;
        let mut create = D3DKMT_CREATEDEVICE::default();
        create.Anonymous.hAdapter = guard.adapter;
        ok(D3DKMTCreateDevice(&mut create))?;
        guard.device = create.hDevice;
        let allocation = guard.primary_from_texture(handle, b.source_id)?;
        if !verify() {
            return Err("Remote source changed before ownership");
        }
        let owner = D3DKMT_SETVIDPNSOURCEOWNER {
            hDevice: guard.device,
            pType: &D3DKMT_VIDPNSOURCEOWNER_EXCLUSIVE,
            pVidPnSourceId: &b.source_id,
            VidPnSourceCount: 1,
        };
        ok(D3DKMTSetVidPnSourceOwner(&owner))?;
        guard.owner = true;
        let mut request = D3DKMT_SETDISPLAYMODE {
            hDevice: guard.device,
            hPrimaryAllocation: allocation,
            ScanLineOrdering: D3DDDI_VSSLO_PROGRESSIVE,
            DisplayOrientation: D3DDDI_ROTATION(b.rotation as i32),
            ..Default::default()
        }; // PreserveVidPn must be clear to rebuild the source.
        for _ in 0..5 {
            if !verify() {
                return Err("Remote source changed before mode commit");
            }
            let status = D3DKMTSetDisplayMode(&mut request);
            if status.0 as u32 != 0xc01e0005 {
                ok(status)?;
                let start = Instant::now();
                while start.elapsed() < Duration::from_millis(400) {
                    if verify() && b.active_hdr() {
                        return Ok(());
                    }
                    std::thread::sleep(Duration::from_millis(30));
                }
                return Err("Windows did not activate HDR");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err("Remote mode changed during activation")
    }
}

fn storage(size: u32) -> Result<Vec<u8>> {
    if size > 4 * 1024 * 1024 {
        return Err("Unexpected resource size");
    }
    Ok(vec![0; size as usize])
}

fn ptr(bytes: &mut [u8]) -> *mut std::ffi::c_void {
    if bytes.is_empty() {
        std::ptr::null_mut()
    } else {
        bytes.as_mut_ptr().cast()
    }
}

impl Resources {
    fn primary_from_texture(&mut self, texture: HANDLE, source: u32) -> Result<u32> {
        let mut info = D3DKMT_QUERYRESOURCEINFOFROMNTHANDLE {
            hDevice: self.device,
            hNtHandle: texture,
            ..Default::default()
        };
        // SAFETY: The caller owns both handles and a full writable query packet.
        ok(unsafe { D3DKMTQueryResourceInfoFromNtHandle(&mut info) })?;
        if info.NumAllocations != 1 {
            return Err("A single FP16 allocation is required");
        }
        let mut runtime = storage(info.PrivateRuntimeDataSize)?;
        let mut resource = storage(info.ResourcePrivateDriverDataSize)?;
        let mut allocations = storage(info.TotalPrivateDriverDataSize)?;
        let mut item = D3DDDI_OPENALLOCATIONINFO2::default();
        let mut open = D3DKMT_OPENRESOURCEFROMNTHANDLE {
            hDevice: self.device,
            hNtHandle: texture,
            NumAllocations: 1,
            pOpenAllocationInfo2: &mut item,
            PrivateRuntimeDataSize: info.PrivateRuntimeDataSize,
            pPrivateRuntimeData: ptr(&mut runtime),
            ResourcePrivateDriverDataSize: info.ResourcePrivateDriverDataSize,
            pResourcePrivateDriverData: ptr(&mut resource),
            TotalPrivateDriverDataBufferSize: info.TotalPrivateDriverDataSize,
            pTotalPrivateDriverDataBuffer: ptr(&mut allocations),
            ..Default::default()
        };
        // SAFETY: Every output allocation is owned by this stack through both
        // synchronous calls. Reject a returned span outside the supplied data.
        ok(unsafe { D3DKMTOpenResourceFromNtHandle(&mut open) })?;
        self.opened = open.hResource;
        let valid = [&resource, &allocations].iter().any(|buf| {
            let offset = (item.pPrivateDriverData as usize).checked_sub(buf.as_ptr() as usize);
            offset
                .and_then(|n| n.checked_add(item.PrivateDriverDataSize as usize))
                .is_some_and(|end| end <= buf.len())
        });
        if !valid || item.PrivateDriverDataSize == 0 || self.opened == 0 {
            return Err("Invalid FP16 allocation response");
        }
        let mut primary = D3DDDI_ALLOCATIONINFO2 {
            pPrivateDriverData: item.pPrivateDriverData.cast_mut(),
            PrivateDriverDataSize: item.PrivateDriverDataSize,
            VidPnSourceId: source,
            Flags: D3DDDI_ALLOCATIONINFO2_1 { Value: 1 },
            ..Default::default()
        };
        let mut create = D3DKMT_CREATEALLOCATION {
            hDevice: self.device,
            pPrivateRuntimeData: ptr(&mut runtime),
            PrivateRuntimeDataSize: info.PrivateRuntimeDataSize,
            PrivateDriverDataSize: info.ResourcePrivateDriverDataSize,
            NumAllocations: 1,
            Flags: D3DKMT_CREATEALLOCATIONFLAGS { _bitfield: 1 },
            ..Default::default()
        };
        create.Anonymous1.pPrivateDriverData = ptr(&mut resource);
        create.Anonymous2.pAllocationInfo2 = &mut primary;
        // SAFETY: Reuse the device's opaque description unchanged for one
        // primary on the verified VidPn source. All spans remain in scope.
        ok(unsafe { D3DKMTCreateAllocation(&mut create) })?;
        self.primary = create.hResource;
        if self.primary == 0 || primary.hAllocation == 0 {
            return Err("No FP16 primary");
        }
        Ok(primary.hAllocation)
    }
}
