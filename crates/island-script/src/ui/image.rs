use super::{
    options::{Finite, Options},
    tree::leaf,
};
use crate::native::handle_value;
use island_core::view::{DecodedImage, Image, Size, ViewKind};
use mlua::{Error, ExternalResult, Function, Lua, Result, Value};
use std::{
    collections::HashMap,
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
    ptr,
    sync::{Arc, Weak},
};
use windows::Win32::{Graphics::Imaging::*, System::Com::*, UI::WindowsAndMessaging::HICON};

type Pixels = (u32, u32);

impl crate::PluginSpec {
    /// 仅在后台线程调用。离线插件的 Header 图标复用 ui.image 解码，不创建 VM。
    pub fn decode_icon(
        &self,
        size_dip: f32,
    ) -> std::result::Result<Option<Arc<DecodedImage>>, String> {
        let Some(island_core::prefs::PluginIcon::Asset(path)) = &self.icon else {
            return Ok(None);
        };
        if !size_dip.is_finite() || size_dip <= 0. {
            return Err("expected a positive icon size".into());
        }
        let path = self.source.with_file_name(path.as_ref());
        let bytes = fs::read(path).map_err(|e| e.to_string())?;
        decode_image(&bytes, Some(Size::new(size_dip, size_dip))).map(Some)
    }
}

/// 商店和离线 Header 均在后台复用 ui.image 的 WIC 路径。
pub fn decode_image(
    bytes: &[u8],
    size: Option<Size>,
) -> std::result::Result<Arc<DecodedImage>, String> {
    let _com = match crate::pump::Apartment::new() {
        Ok(apartment) => Some(apartment),
        // 文件选择等后台服务可能已初始化 STA；复用其 COM，不配对释放调用者的引用。
        Err(e) if e.code() == windows::Win32::Foundation::RPC_E_CHANGED_MODE => None,
        Err(e) => return Err(e.to_string()),
    };
    Decoder::new()
        .and_then(|mut decoder| decoder.encoded_with_limit(bytes, size, 16 * 1024 * 1024))
        .map_err(|e| e.to_string())
}

fn image_size(opts: &Options) -> Result<Option<Size>> {
    let size = match opts.get::<Value>("size")? {
        None => return Ok(None),
        Some(Value::Table(t)) => Size::new(t.get::<Finite>("w")?.0, t.get::<Finite>("h")?.0),
        Some(value) => {
            let side = Finite::parse(value)?.0;
            Size::new(side, side)
        }
    };
    if size.width <= 0. || size.height <= 0. {
        return Err(Error::runtime("image size must be positive"));
    }
    Ok(Some(size))
}

fn pixel_size(size: Option<Size>, natural: Pixels) -> Pixels {
    // Cover the maximum supported display scale (250%) without upsampling the source.
    let axis = |dip: f32, pixels| ((dip * 2.5).ceil() as u32).min(pixels);
    size.map_or(natural, |s| {
        (axis(s.width, natural.0), axis(s.height, natural.1))
    })
}

pub(super) fn constructor(lua: &Lua, source_dir: &Path) -> Result<Function> {
    let dir = source_dir.to_owned();
    let mut decoder = None;
    lua.create_function_mut(move |lua, (source, opts): (Value, Options)| {
        let size = image_size(&opts)?;
        let decoder = match decoder.as_mut() {
            Some(d) => d,
            None => decoder.insert(Decoder::new()?),
        };
        let source = match source {
            Value::String(path) => {
                let path = dir.join(path.to_str()?.as_ref());
                decoder.encoded(&fs::read(path)?, size)?
            }
            Value::Table(t) => match (t.get("bytes")?, t.get("hicon")?) {
                (Value::String(bytes), Value::Nil) => decoder.encoded(&bytes.as_bytes(), size)?,
                (Value::Nil, handle) if !handle.is_nil() => {
                    let hicon = HICON(handle_value(lua, handle)? as *mut _);
                    decoder.icon(hicon, size)?
                }
                _ => return Err(Error::runtime("expected image bytes or an HICON")),
            },
            _ => return Err(Error::runtime("expected an image path, bytes or an HICON")),
        };
        leaf(
            lua,
            &opts,
            ViewKind::Image(Image {
                source,
                size,
                corner: opts.number("corner")?,
            }),
        )
    })
}

struct Variants {
    natural: Pixels,
    decoded: HashMap<Pixels, Weak<DecodedImage>>,
}

struct Decoder {
    cache: HashMap<u64, Variants>,
    factory: IWICImagingFactory,
}

impl Decoder {
    fn new() -> Result<Self> {
        // SAFETY: The plugin message pump owns an MTA reference until after the VM is dropped.
        let factory =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
                .into_lua_err()?;
        Ok(Self {
            cache: HashMap::new(),
            factory,
        })
    }

    fn lookup(&self, hash: u64, size: Option<Size>) -> Option<Arc<DecodedImage>> {
        let variants = self.cache.get(&hash)?;
        variants
            .decoded
            .get(&pixel_size(size, variants.natural))?
            .upgrade()
    }

    fn encoded(&mut self, bytes: &[u8], size: Option<Size>) -> Result<Arc<DecodedImage>> {
        self.encoded_with_limit(bytes, size, u64::MAX)
    }

    fn encoded_with_limit(
        &mut self,
        bytes: &[u8],
        size: Option<Size>,
        limit: u64,
    ) -> Result<Arc<DecodedImage>> {
        let hash = source_hash(bytes);
        if let Some(image) = self.lookup(hash, size) {
            return Ok(image);
        }
        if bytes.is_empty() || bytes.len() > u32::MAX as usize {
            return Err(Error::runtime("invalid WIC stream length"));
        }
        // SAFETY: The WIC decoder only reads the buffer. The slice outlives the stream and
        // its dependent frame, scaler and converter; no COM interface is retained in the result.
        let frame = unsafe {
            let stream = self.factory.CreateStream().into_lua_err()?;
            stream.InitializeFromMemory(bytes).into_lua_err()?;
            let decoder = self
                .factory
                .CreateDecoderFromStream(&stream, ptr::null(), WICDecodeMetadataCacheOnDemand)
                .into_lua_err()?;
            decoder.GetFrame(0).into_lua_err()?
        };
        let (w, h) = dimensions(&frame)?;
        if u64::from(w) * u64::from(h) > limit {
            return Err(Error::runtime("图像像素数超出限制"));
        }
        self.decode(&frame, hash, (w, h), size)
    }

    fn icon(&mut self, hicon: HICON, size: Option<Size>) -> Result<Arc<DecodedImage>> {
        if hicon.is_invalid() {
            return Err(Error::runtime("expected a live HICON"));
        }
        // SAFETY: The plugin lends the HICON for this call. Its WIC bitmap owns a copy of
        // the icon's pixels. The handle is never retained as either a cache key or a resource.
        let bitmap = unsafe { self.factory.CreateBitmapFromHICON(hicon) }.into_lua_err()?;
        let natural = dimensions(&bitmap)?;
        let hash = source_hash((natural, copy_pixels(&bitmap, natural)?));
        if let Some(image) = self.lookup(hash, size) {
            return Ok(image);
        }
        self.decode(&bitmap, hash, natural, size)
    }

    fn decode(
        &mut self,
        bitmap: &IWICBitmapSource,
        hash: u64,
        natural: Pixels,
        size: Option<Size>,
    ) -> Result<Arc<DecodedImage>> {
        let target @ (width, height) = pixel_size(size, natural);
        // SAFETY: All input interfaces are local to the plugin thread and remain live through
        // conversion. Interpolating premultiplied colors avoids fringes at transparent edges.
        let source = unsafe {
            let source =
                WICConvertBitmapSource(&GUID_WICPixelFormat32bppPBGRA, bitmap).into_lua_err()?;
            if target == natural {
                source
            } else {
                let scaler = self.factory.CreateBitmapScaler().into_lua_err()?;
                scaler
                    .Initialize(
                        &source,
                        width,
                        height,
                        WICBitmapInterpolationModeHighQualityCubic,
                    )
                    .into_lua_err()?;
                scaler.into()
            }
        };
        let mut bgra = copy_pixels(&source, target)?;
        if target != natural {
            // Cubic interpolation can overshoot at an alpha edge (e.g. R=134, A=122).
            // Keep the texture in the valid range for premultiplied composition.
            for pixel in bgra.as_chunks_mut::<4>().0 {
                let alpha = pixel[3];
                for channel in &mut pixel[..3] {
                    *channel = (*channel).min(alpha);
                }
            }
        }
        let image = Arc::new(DecodedImage {
            width,
            height,
            source_hash: hash,
            bgra,
        });
        self.cache.retain(|_, variants| {
            variants.decoded.retain(|_, old| old.strong_count() != 0);
            !variants.decoded.is_empty()
        });
        let variants = self.cache.entry(hash).or_insert_with(|| Variants {
            natural,
            decoded: HashMap::new(),
        });
        variants.decoded.insert(target, Arc::downgrade(&image));
        Ok(image)
    }
}

fn source_hash(data: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    data.hash(&mut hasher);
    hasher.finish()
}

fn dimensions(bitmap: &IWICBitmapSource) -> Result<Pixels> {
    let (mut w, mut h) = (0, 0);
    // SAFETY: Both outputs are writable and the bitmap remains live for the call.
    unsafe { bitmap.GetSize(&mut w, &mut h) }.into_lua_err()?;
    Ok((w, h))
}

fn copy_pixels(bitmap: &IWICBitmapSource, (width, height): Pixels) -> Result<Box<[u8]>> {
    let invalid = || Error::runtime("image dimensions exceed WIC's pixel buffer range");
    let stride = width.checked_mul(4).ok_or_else(invalid)?;
    let len = stride
        .checked_mul(height)
        .filter(|n| *n != 0)
        .ok_or_else(invalid)? as usize;
    let mut data = Vec::new();
    data.try_reserve_exact(len).into_lua_err()?;
    data.resize(len, 0);
    // SAFETY: Copy the whole 32bpp bitmap into its checked, tightly packed buffer.
    unsafe { bitmap.CopyPixels(ptr::null(), stride, &mut data) }.into_lua_err()?;
    Ok(data.into_boxed_slice())
}
