use anyhow::{Context as _, Result};
use gpui::{Bounds, ContentMask, LiquidGlass, ScaledPixels};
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

const MAX_DIRTY_RECTS: usize = 32;
const MAX_MIP_LEVELS: u32 = 6;

#[derive(Clone, Copy)]
struct RectF {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

impl RectF {
    fn from_bounds(bounds: &Bounds<ScaledPixels>) -> Self {
        Self {
            x0: bounds.origin.x.0,
            y0: bounds.origin.y.0,
            x1: bounds.origin.x.0 + bounds.size.width.0,
            y1: bounds.origin.y.0 + bounds.size.height.0,
        }
    }

    fn is_empty(&self) -> bool {
        !(self.x1 > self.x0 && self.y1 > self.y0)
    }

    fn intersects(&self, other: &Self) -> bool {
        self.x0 < other.x1 && other.x0 < self.x1 && self.y0 < other.y1 && other.y0 < self.y1
    }

    fn union(&self, other: &Self) -> Self {
        Self {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }

    fn contains(&self, other: &Self) -> bool {
        self.x0 <= other.x0 && self.y0 <= other.y0 && self.x1 >= other.x1 && self.y1 >= other.y1
    }
}

#[derive(Default)]
pub(crate) struct Backdrop {
    device: Option<ID3D11Device>,
    texture: Option<ID3D11Texture2D>,
    view: Option<ID3D11ShaderResourceView>,
    size: (u32, u32),
    format: DXGI_FORMAT,
    has_mips: bool,
    captured_this_frame: bool,
    captured_full_mips: bool,
    captured_region: Option<RectF>,
    last_rt_ptr: usize,
    dirty_rects: Vec<RectF>,
}

impl Backdrop {
    pub(crate) fn clear(&mut self) {
        self.device = None;
        self.texture = None;
        self.view = None;
        self.size = (0, 0);
        self.format = DXGI_FORMAT_UNKNOWN;
        self.has_mips = false;
        self.begin_frame();
    }

    pub(crate) fn begin_frame(&mut self) {
        self.captured_this_frame = false;
        self.captured_full_mips = false;
        self.captured_region = None;
        self.last_rt_ptr = 0;
        self.dirty_rects.clear();
    }

    pub(crate) fn invalidate(&mut self) {
        self.captured_this_frame = false;
        self.captured_full_mips = false;
        self.captured_region = None;
        self.dirty_rects.clear();
    }

    pub(crate) fn mark_dirty_bounds(
        &mut self,
        bounds: &Bounds<ScaledPixels>,
        mask: &ContentMask<ScaledPixels>,
    ) {
        if !self.captured_this_frame {
            return;
        }
        let clipped = bounds.intersect(&mask.bounds);
        if clipped.is_empty() {
            return;
        }
        self.mark_dirty_rect(RectF::from_bounds(&clipped));
    }

    pub(crate) fn mark_dirty_unmasked(&mut self, bounds: &Bounds<ScaledPixels>) {
        if !self.captured_this_frame || bounds.is_empty() {
            return;
        }
        self.mark_dirty_rect(RectF::from_bounds(bounds));
    }

    fn mark_dirty_rect(&mut self, rect: RectF) {
        if rect.is_empty() {
            return;
        }
        for existing in &mut self.dirty_rects {
            if existing.contains(&rect) {
                return;
            }
            if existing.intersects(&rect) {
                *existing = existing.union(&rect);
                return;
            }
        }
        if self.dirty_rects.len() >= MAX_DIRTY_RECTS {
            let mut merged = rect;
            for existing in self.dirty_rects.drain(..) {
                merged = merged.union(&existing);
            }
            self.dirty_rects.push(merged);
        } else {
            self.dirty_rects.push(rect);
        }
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
        let rt_ptr = src_resource.as_raw() as usize;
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
            let max_dim = src_desc.Width.max(src_desc.Height);
            let mip_levels = if has_mips {
                (u32::BITS - max_dim.leading_zeros()).min(MAX_MIP_LEVELS)
            } else {
                1
            };
            let desc = D3D11_TEXTURE2D_DESC {
                Width: src_desc.Width,
                Height: src_desc.Height,
                MipLevels: mip_levels,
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
            self.invalidate();
        }
        let Some(dst_tex) = self.texture.clone() else {
            return Ok(None);
        };
        let Some(view) = self.view.clone() else {
            return Ok(None);
        };

        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        let mut need_mips = false;
        for g in glasses {
            let clipped = g.bounds.intersect(&g.content_mask.bounds);
            if clipped.is_empty() {
                continue;
            }
            if g.blur_sigma > 1.48 {
                need_mips = true;
            }
            let margin = (g.blur_sigma * 0.45 + 3.0).ceil();
            min_x = min_x.min(clipped.origin.x.0 - margin);
            min_y = min_y.min(clipped.origin.y.0 - margin);
            max_x = max_x.max(clipped.origin.x.0 + clipped.size.width.0 + margin);
            max_y = max_y.max(clipped.origin.y.0 + clipped.size.height.0 + margin);
        }
        if !min_x.is_finite() || max_x <= min_x || max_y <= min_y {
            return Ok(None);
        }
        let sample_rect = RectF {
            x0: min_x.floor().max(0.0),
            y0: min_y.floor().max(0.0),
            x1: max_x.ceil().min(src_desc.Width as f32),
            y1: max_y.ceil().min(src_desc.Height as f32),
        };
        if sample_rect.is_empty() {
            return Ok(None);
        }

        let need_mips = need_mips && self.has_mips;
        let can_reuse = self.captured_this_frame
            && self.last_rt_ptr == rt_ptr
            && !self.dirty_rects.iter().any(|d| d.intersects(&sample_rect))
            && if need_mips {
                self.captured_full_mips
            } else {
                self.captured_full_mips
                    || self
                        .captured_region
                        .is_some_and(|region| region.contains(&sample_rect))
            };
        if can_reuse {
            return Ok(Some(view.clone()));
        }

        if need_mips {
            unsafe {
                context.CopySubresourceRegion(&dst_tex, 0, 0, 0, 0, &src_resource, 0, None);
                context.GenerateMips(&view);
            }
            self.captured_this_frame = true;
            self.captured_full_mips = true;
            self.captured_region = Some(RectF {
                x0: 0.0,
                y0: 0.0,
                x1: src_desc.Width as f32,
                y1: src_desc.Height as f32,
            });
            self.last_rt_ptr = rt_ptr;
            self.dirty_rects.clear();
            return Ok(Some(view.clone()));
        }

        let copy_pad = 6.0f32;
        let left = (sample_rect.x0 - copy_pad).floor().max(0.0) as u32;
        let top = (sample_rect.y0 - copy_pad).floor().max(0.0) as u32;
        let right = ((sample_rect.x1 + copy_pad).ceil() as u32).min(src_desc.Width);
        let bottom = ((sample_rect.y1 + copy_pad).ceil() as u32).min(src_desc.Height);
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
                &dst_tex,
                0,
                left,
                top,
                0,
                &src_resource,
                0,
                Some(&region),
            );
        }
        let copy_rect = RectF {
            x0: left as f32,
            y0: top as f32,
            x1: right as f32,
            y1: bottom as f32,
        };
        if self.captured_this_frame && self.last_rt_ptr == rt_ptr && self.captured_full_mips {
            self.mark_dirty_rect(copy_rect);
        } else {
            self.captured_this_frame = true;
            self.captured_full_mips = false;
            self.captured_region = Some(copy_rect);
            self.last_rt_ptr = rt_ptr;
            self.dirty_rects.clear();
        }
        Ok(Some(view.clone()))
    }
}
