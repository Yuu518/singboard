use anyhow::{Context as _, Result};
use gpui::LiquidGlass;
use windows::{
    Win32::Graphics::{
        Direct3D11::{
            D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX,
            D3D11_FORMAT_SUPPORT_MIP_AUTOGEN, D3D11_FORMAT_SUPPORT_RENDER_TARGET,
            D3D11_RESOURCE_MISC_GENERATE_MIPS, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
            ID3D11Device, ID3D11DeviceContext, ID3D11RenderTargetView, ID3D11ShaderResourceView,
            ID3D11Texture2D,
        },
        Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC},
    },
    core::Interface as _,
};

#[derive(Default)]
pub(crate) struct Backdrop {
    device: Option<ID3D11Device>,
    texture: Option<ID3D11Texture2D>,
    view: Option<ID3D11ShaderResourceView>,
    size: (u32, u32),
    format: DXGI_FORMAT,
    has_mips: bool,
}

impl Backdrop {
    pub(crate) fn clear(&mut self) {
        self.device = None;
        self.texture = None;
        self.view = None;
        self.size = (0, 0);
        self.format = DXGI_FORMAT_UNKNOWN;
        self.has_mips = false;
    }

    pub(crate) fn capture(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        glasses: &[LiquidGlass],
    ) -> Result<Option<ID3D11ShaderResourceView>> {
        if glasses.is_empty() {
            return Ok(None);
        }
        let mut rtv: [Option<ID3D11RenderTargetView>; 1] = [None];
        unsafe {
            context.OMGetRenderTargets(Some(&mut rtv), None);
        }
        let Some(rtv) = rtv[0].take() else {
            return Ok(None);
        };
        let src_resource = unsafe { rtv.GetResource()? };
        let src_tex: ID3D11Texture2D = src_resource.cast()?;
        let mut src_desc = D3D11_TEXTURE2D_DESC::default();
        unsafe {
            src_tex.GetDesc(&mut src_desc);
        }
        if src_desc.Width == 0 || src_desc.Height == 0 || src_desc.SampleDesc.Count > 1 {
            return Ok(None);
        }
        let target_size = (src_desc.Width, src_desc.Height);
        if self.device.as_ref() != Some(device)
            || self.size != target_size
            || self.format != src_desc.Format
            || self.texture.is_none()
        {
            let support = unsafe { device.CheckFormatSupport(src_desc.Format) }.unwrap_or(0);
            let required = (D3D11_FORMAT_SUPPORT_MIP_AUTOGEN.0
                | D3D11_FORMAT_SUPPORT_RENDER_TARGET.0) as u32;
            let has_mips = (support & required) == required;
            let desc = D3D11_TEXTURE2D_DESC {
                Width: src_desc.Width,
                Height: src_desc.Height,
                MipLevels: if has_mips { 0 } else { 1 },
                ArraySize: 1,
                Format: src_desc.Format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: if has_mips {
                    (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32
                } else {
                    D3D11_BIND_SHADER_RESOURCE.0 as u32
                },
                CPUAccessFlags: 0,
                MiscFlags: if has_mips {
                    D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32
                } else {
                    0
                },
            };
            let mut texture = None;
            let mut view = None;
            unsafe {
                device.CreateTexture2D(&desc, None, Some(&mut texture))?;
                let tex = texture.as_ref().context("liquid glass backdrop texture")?;
                device.CreateShaderResourceView(tex, None, Some(&mut view))?;
            }
            self.device = Some(device.clone());
            self.texture = texture;
            self.view = view;
            self.size = target_size;
            self.format = src_desc.Format;
            self.has_mips = has_mips;
        }
        let Some(dst_tex) = self.texture.as_ref() else {
            return Ok(None);
        };
        if self.has_mips {
            let Some(view) = self.view.as_ref() else {
                return Ok(None);
            };
            unsafe {
                context.CopySubresourceRegion(dst_tex, 0, 0, 0, 0, &src_resource, 0, None);
                context.GenerateMips(view);
            }
            return Ok(Some(view.clone()));
        }
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for g in glasses {
            let clipped = g.bounds.intersect(&g.content_mask.bounds);
            if clipped.is_empty() {
                continue;
            }
            let margin = (g.blur_sigma * 2.5 + g.refract_amount * 1.25 + 8.0).ceil();
            min_x = min_x.min(clipped.origin.x.0 - margin);
            min_y = min_y.min(clipped.origin.y.0 - margin);
            max_x = max_x.max(clipped.origin.x.0 + clipped.size.width.0 + margin);
            max_y = max_y.max(clipped.origin.y.0 + clipped.size.height.0 + margin);
        }
        if !min_x.is_finite() || max_x <= min_x || max_y <= min_y {
            return Ok(None);
        }
        let left = (min_x.floor().max(0.0) as u32).min(src_desc.Width);
        let top = (min_y.floor().max(0.0) as u32).min(src_desc.Height);
        let right = (max_x.ceil().max(0.0) as u32).min(src_desc.Width);
        let bottom = (max_y.ceil().max(0.0) as u32).min(src_desc.Height);
        if right <= left || bottom <= top {
            return Ok(None);
        }
        let region = D3D11_BOX {
            left,
            top,
            front: 0,
            right,
            bottom,
            back: 1,
        };
        unsafe {
            context.CopySubresourceRegion(
                dst_tex,
                0,
                left,
                top,
                0,
                &src_resource,
                0,
                Some(&region),
            );
        }
        Ok(self.view.clone())
    }
}
