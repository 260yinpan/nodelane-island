mod content;
#[cfg(test)]
mod tests;

use super::{Pixels, Scene, Stats};
use content::Content;
use std::slice;
use windows::{
    Win32::{
        Foundation::{E_POINTER, HWND},
        Graphics::{
            Direct3D::{
                D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0,
                D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
            },
            Direct3D11::*,
            DirectComposition::*,
            Dxgi::{Common::*, *},
        },
    },
    core::{Error, Interface, Result},
};

fn created<T>(create: impl FnOnce(&mut Option<T>) -> Result<()>) -> Result<T> {
    let mut object = None;
    create(&mut object)?;
    object.ok_or_else(|| Error::from(E_POINTER))
}

// Three 16-byte registers, in the order of the HLSL cbuffer.
#[repr(C)]
struct Constants {
    center: [f32; 2],
    half_size: [f32; 2],
    radius: f32,
    exponent: f32,
    hover: f32,
    morph: f32,
    dpi_scale: f32,
    has_content: u32,
    padding: [f32; 2],
}

const _: () = assert!(size_of::<Constants>() == 48);

pub(crate) struct Renderer {
    _target: IDCompositionTarget,
    composition: IDCompositionDevice,
    chain: IDXGISwapChain1,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    back: ID3D11Texture2D,
    output: ID3D11RenderTargetView,
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    constants: ID3D11Buffer,
    viewport: D3D11_VIEWPORT,
    content: Content,
}

impl Renderer {
    pub(crate) fn is_valid(&self) -> Result<bool> {
        // SAFETY: Called on the DComp owner thread in response to its WM_PAINT notification.
        unsafe {
            self.composition
                .CheckDeviceState()
                .map(|state| state.as_bool())
        }
    }

    pub(crate) fn new(hwnd: HWND, width: u32, height: u32) -> Result<Self> {
        // SAFETY: The UI thread owns the live HWND. All output slots are writable and
        // every surface, view and visual is created from this device or its DXGI adapter.
        unsafe {
            let device = created(|out| {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    Default::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&[D3D_FEATURE_LEVEL_11_0]),
                    D3D11_SDK_VERSION,
                    Some(out),
                    None,
                    None,
                )
            })?;
            let context = device.GetImmediateContext()?;
            let dxgi: IDXGIDevice = device.cast()?;
            let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: width,
                Height: height,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                ..Default::default()
            };
            let chain = factory.CreateSwapChainForComposition(&device, &desc, None)?;
            let back: ID3D11Texture2D = chain.GetBuffer(0)?;
            let output = created(|out| device.CreateRenderTargetView(&back, None, Some(out)))?;
            let vertex = created(|out| {
                device.CreateVertexShader(
                    include_bytes!(concat!(env!("OUT_DIR"), "/blob.vs.cso")),
                    None,
                    Some(out),
                )
            })?;
            let pixel = created(|out| {
                device.CreatePixelShader(
                    include_bytes!(concat!(env!("OUT_DIR"), "/blob.ps.cso")),
                    None,
                    Some(out),
                )
            })?;
            let constants = created(|out| {
                device.CreateBuffer(
                    &D3D11_BUFFER_DESC {
                        ByteWidth: size_of::<Constants>() as u32,
                        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                        ..Default::default()
                    },
                    None,
                    Some(out),
                )
            })?;
            let content = Content::new(&device, &dxgi, &desc)?;
            let viewport = D3D11_VIEWPORT {
                Width: width as f32,
                Height: height as f32,
                MaxDepth: 1.0,
                ..Default::default()
            };
            let composition: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            let target = composition.CreateTargetForHwnd(hwnd, true)?;
            let visual = composition.CreateVisual()?;
            visual.SetContent(&chain)?;
            target.SetRoot(&visual)?;
            Ok(Self {
                _target: target,
                composition,
                chain,
                device,
                context,
                back,
                output,
                vertex,
                pixel,
                constants,
                viewport,
                content,
            })
        }
    }

    pub(crate) fn draw(
        &self,
        scene: &Scene,
        stats: Option<&Stats>,
        capture: bool,
    ) -> Result<Option<Pixels>> {
        if let Some(stats) = stats {
            self.content.draw(scene, stats)?;
        }
        let half = [scene.width * 0.5, scene.height * 0.5];
        let constants = Constants {
            center: [scene.center_x, scene.top + half[1]],
            half_size: half,
            radius: scene.radius.min(half[0]).min(half[1]),
            exponent: scene.exponent,
            hover: scene.hover.clamp(0.0, 1.0),
            morph: scene.morph.clamp(0.0, 1.0),
            dpi_scale: scene.dpi_scale,
            has_content: u32::from(stats.is_some()),
            padding: [0.0; 2],
        };
        // SAFETY: This immediate context is confined to the UI thread. The constant
        // buffer exactly fits the initialized value; the offscreen D2D draw has ended.
        unsafe {
            self.context.UpdateSubresource(
                &self.constants,
                0,
                None,
                (&raw const constants).cast(),
                0,
                0,
            );
            self.context
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.context.VSSetShader(&self.vertex, None);
            self.context.PSSetShader(&self.pixel, None);
            self.context
                .PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            self.context
                .PSSetShaderResources(0, Some(&[Some(self.content.view.clone())]));
            self.context
                .RSSetViewports(Some(slice::from_ref(&self.viewport)));
            self.context
                .OMSetRenderTargets(Some(&[Some(self.output.clone())]), None);
            self.context.Draw(3, 0);
            self.context.PSSetShaderResources(0, Some(&[None]));
        }
        let staging = capture.then(|| self.stage_back_buffer()).transpose()?;
        // SAFETY: Any readback copy is queued before this flip. The target retains the visual tree.
        unsafe {
            // DComposition supplies the pacing signal for each submitted frame.
            self.chain.Present(0, DXGI_PRESENT(0)).ok()?;
            self.composition.Commit()?;
        }
        staging.map(|texture| self.pixels(&texture)).transpose()
    }

    pub(crate) fn submitted(&self) -> Result<u32> {
        // SAFETY: The live flip chain belongs to this render thread.
        unsafe { self.chain.GetLastPresentCount() }
    }

    /// A new chain can return S_OK before its first display. A disjoint HRESULT
    /// tells the caller to start a new baseline.
    pub(crate) fn frame_statistics(&self) -> Result<Option<DXGI_FRAME_STATISTICS>> {
        let mut sample = DXGI_FRAME_STATISTICS::default();
        // SAFETY: The UI thread owns the live flip chain and a writable output structure.
        unsafe { self.chain.GetFrameStatistics(&mut sample)? };
        Ok((sample.SyncQPCTime != 0).then_some(sample))
    }

    fn stage_back_buffer(&self) -> Result<ID3D11Texture2D> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: The staging resource matches the actual back buffer's dimensions,
        // subresources and format, on the same D3D11 device.
        unsafe {
            self.back.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.MiscFlags = 0;
            let texture = created(|out| self.device.CreateTexture2D(&desc, None, Some(out)))?;
            self.context.CopyResource(&texture, &self.back);
            Ok(texture)
        }
    }

    fn pixels(&self, texture: &ID3D11Texture2D) -> Result<Pixels> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: Map synchronizes the staging copy. For each of Height rows only
        // Width * 4 initialized BGRA bytes are read. No slice survives Unmap.
        unsafe {
            texture.GetDesc(&mut desc);
            let row = desc.Width as usize * 4;
            let mut bgra = Vec::with_capacity(row * desc.Height as usize);
            self.context
                .Map(texture, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            for y in 0..desc.Height as usize {
                let start = mapped.pData.cast::<u8>().add(y * mapped.RowPitch as usize);
                bgra.extend_from_slice(slice::from_raw_parts(start, row));
            }
            self.context.Unmap(texture, 0);
            Ok(Pixels {
                width: desc.Width,
                height: desc.Height,
                bgra,
            })
        }
    }
}
