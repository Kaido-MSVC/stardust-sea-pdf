//! 色彩空間（ISO 32000-1 §8.6）。只做數值換算，不套用 ICC 描述檔或校正參數。

use std::rc::Rc;

use crate::buffers::ManagedVec;
use crate::font::{lookup, with_value};
use crate::function::{Function, MAX_COMPONENTS};
use crate::syntax::object::{Dict, Value, field, required};
use crate::syntax::resolver::Resolver;
use crate::{Error, Result};

/// 色彩空間的巢狀上限，也用來阻擋循環參照。
const MAX_DEPTH: usize = 8;

/// 依通道數解讀的裝置色彩，不做色彩管理。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Space {
    Gray,
    Rgb,
    Cmyk,
}

impl Space {
    pub(crate) fn count(self) -> usize {
        match self {
            Self::Gray => 1,
            Self::Rgb => 3,
            Self::Cmyk => 4,
        }
    }

    pub(crate) fn rgb(self, [a, b, c, d]: [f64; 4]) -> [f64; 3] {
        match self {
            Self::Gray => [a; 3],
            Self::Rgb => [a, b, c],
            Self::Cmyk => cmyk([a, b, c, d]),
        }
    }

    fn from_name(name: &[u8]) -> Option<Self> {
        match name {
            b"DeviceGray" | b"G" | b"CalGray" => Some(Self::Gray),
            b"DeviceRGB" | b"RGB" | b"CalRGB" => Some(Self::Rgb),
            b"DeviceCMYK" | b"CMYK" => Some(Self::Cmyk),
            _ => None,
        }
    }
}

/// 簡單的 CMYK 換算，向量與圖片共用。
pub(crate) fn cmyk([c, m, y, k]: [f64; 4]) -> [f64; 3] {
    [c, m, y].map(|ink| 1. - (ink.clamp(0., 1.) + k.clamp(0., 1.)).min(1.))
}

#[derive(Debug)]
pub(crate) enum ColorSpace {
    Device(Space),
    /// `ICCBased` 依通道數當作裝置色彩，只有初始色不同。
    Profile(Space),
    Indexed {
        base: Box<ColorSpace>,
        high: u8,
        values: ManagedVec<u8>,
    },
    /// `Separation` 與 `DeviceN`。
    Tint {
        transform: Function,
        alternate: Box<ColorSpace>,
    },
    /// CIE 1976 L*a*b*。
    Lab(Lab),
    /// 無色圖樣另有底層色彩空間。
    Pattern(Option<Rc<ColorSpace>>),
}

/// `Lab` 色彩空間的參數。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Lab {
    white: [f64; 3],
    /// a* 與 b* 的範圍。
    range: [[f64; 2]; 2],
}

impl Lab {
    const LIGHTNESS: [f64; 2] = [0., 100.];

    fn read(resolver: &mut Resolver<'_>, value: &Value) -> Result<Self> {
        with_value(resolver, value, |resolver, value| {
            let dict = value.dict()?;
            let mut numbers = |key: &[u8]| {
                lookup(resolver, dict, key, |value| {
                    value
                        .array()?
                        .iter()
                        .map(Value::number)
                        .collect::<Result<Vec<_>>>()
                })
            };
            let white = match numbers(b"WhitePoint")?.as_deref() {
                Some(&[x, y, z]) if x > 0. && y > 0. && z > 0. => [x, y, z],
                _ => return Err(Error::Malformed),
            };
            let range = match numbers(b"Range")?.as_deref() {
                None => [[-100., 100.]; 2],
                Some(&[a, b, c, d]) if a <= b && c <= d => [[a, b], [c, d]],
                Some(_) => return Err(Error::Malformed),
            };
            Ok(Self { white, range })
        })
    }

    /// 三個分量的範圍。
    fn ranges(&self) -> [[f64; 2]; 3] {
        [Self::LIGHTNESS, self.range[0], self.range[1]]
    }

    /// 換算為 sRGB。白點對應到 sRGB 的白色，因此白紙仍是白色。
    fn rgb(&self, components: [f64; 3]) -> [f64; 3] {
        /// D65 白點下 XYZ 到線性 sRGB 的矩陣。
        const MATRIX: [[f64; 3]; 3] = [
            [3.240_454_2, -1.537_138_5, -0.498_531_4],
            [-0.969_266, 1.876_010_8, 0.041_556],
            [0.055_643_4, -0.204_025_9, 1.057_225_2],
        ];
        const D65: [f64; 3] = [0.950_47, 1., 1.088_83];
        let ranges = self.ranges();
        let [lightness, a, b] =
            std::array::from_fn(|i| components[i].clamp(ranges[i][0], ranges[i][1]));
        let middle = (lightness + 16.) / 116.;
        let decode = |value: f64| {
            if value >= 6. / 29. {
                value.powi(3)
            } else {
                108. / 841. * (value - 4. / 29.)
            }
        };
        // 相對於白點的比例，乘上 D65 即為換算後的 XYZ，因此不需要原白點的絕對值。
        let relative = [middle + a / 500., middle, middle - b / 200.].map(decode);
        MATRIX.map(|row| {
            let linear: f64 = (0..3).map(|i| row[i] * D65[i] * relative[i]).sum();
            let level = if linear <= 0.003_130_8 {
                12.92 * linear
            } else {
                1.055 * linear.powf(1. / 2.4) - 0.055
            };
            level.clamp(0., 1.)
        })
    }
}

/// 名稱是否為不需資源字典的裝置色彩。
pub(crate) fn is_device(name: &[u8]) -> bool {
    Space::from_name(name).is_some()
}

impl ColorSpace {
    pub(crate) fn parse(
        resolver: &mut Resolver<'_>,
        value: &Value,
        resources: &Dict,
    ) -> Result<Self> {
        Self::nested(resolver, value, Some(resources), 0)
    }

    fn nested(
        resolver: &mut Resolver<'_>,
        value: &Value,
        resources: Option<&Dict>,
        depth: usize,
    ) -> Result<Self> {
        // 有效的色彩空間至多三、四層，更深的是循環參照。
        if depth >= MAX_DEPTH {
            return Err(Error::Malformed);
        }
        with_value(resolver, value, |resolver, value| {
            let Value::Name(name) = value else {
                return Self::array(resolver, value.array()?, resources, depth);
            };
            if let Some(space) = Space::from_name(name) {
                return Ok(Self::Device(space));
            }
            if name == b"Pattern" {
                return Ok(Self::Pattern(None));
            }
            let Some(spaces) = resources.and_then(|dict| field(dict, b"ColorSpace")) else {
                return Err(resolver.unsupported_name("色彩空間", name));
            };
            with_value(resolver, spaces, |resolver, spaces| {
                // 資源中的定義不可再以名稱引用資源。
                let value = required(spaces.dict()?, name)?;
                Self::nested(resolver, value, None, depth + 1)
            })
        })
    }

    fn array(
        resolver: &mut Resolver<'_>,
        items: &[Value],
        resources: Option<&Dict>,
        depth: usize,
    ) -> Result<Self> {
        let [family, rest @ ..] = items else {
            return Err(Error::Malformed);
        };
        let family = with_value(resolver, family, |_, value| Ok(value.name()?.to_vec()))?;
        match (family.as_slice(), rest) {
            (b"Pattern", []) => Ok(Self::Pattern(None)),
            (b"Pattern", [base]) => {
                let base = Self::nested(resolver, base, resources, depth + 1)?;
                if matches!(base, Self::Pattern(_)) {
                    return Err(Error::Malformed);
                }
                Ok(Self::Pattern(Some(Rc::new(base))))
            }
            (b"ICCBased", [profile]) => icc(resolver, profile).map(Self::Profile),
            (b"Indexed" | b"I", [base, high, values]) => {
                let base = Self::nested(resolver, base, resources, depth + 1)?;
                if matches!(base, Self::Pattern(_) | Self::Indexed { .. }) {
                    return Err(Error::Malformed);
                }
                indexed(resolver, base, high, values)
            }
            (b"Separation" | b"DeviceN", [names, alternate, transform, ..]) => {
                let count = with_value(resolver, names, |_, value| match value {
                    Value::Array(names) => Ok(names.len()),
                    value => value.name().map(|_| 1),
                })?;
                let alternate = Self::nested(resolver, alternate, resources, depth + 1)?;
                let transform = Function::parse(resolver, transform)?;
                if !matches!(alternate, Self::Device(_) | Self::Profile(_) | Self::Lab(_))
                    || !(1..=MAX_COMPONENTS).contains(&count)
                    || transform.inputs() != count
                    || transform.outputs() != alternate.count()
                {
                    return Err(Error::Malformed);
                }
                Ok(Self::Tint {
                    transform,
                    alternate: Box::new(alternate),
                })
            }
            (b"Lab", [params]) => Lab::read(resolver, params).map(Self::Lab),
            (name, []) | (name @ (b"CalGray" | b"CalRGB"), [_]) => Space::from_name(name)
                .map(Self::Device)
                .ok_or(Error::Malformed),
            (name, _) => Err(resolver.unsupported_name("色彩空間", name)),
        }
    }

    /// 分量數。圖樣本身沒有分量。
    pub(crate) fn count(&self) -> usize {
        match self {
            Self::Device(space) | Self::Profile(space) => space.count(),
            Self::Indexed { .. } => 1,
            Self::Lab(_) => 3,
            Self::Tint { transform, .. } => transform.inputs(),
            Self::Pattern(base) => base.as_ref().map_or(0, |base| base.count()),
        }
    }

    /// 選用此色彩空間時的初始色。
    pub(crate) fn initial(&self) -> Result<[f64; 3]> {
        match self {
            Self::Device(Space::Cmyk) => Ok(cmyk([0., 0., 0., 1.])),
            Self::Tint { transform, .. } => self.rgb(&[1.; MAX_COMPONENTS][..transform.inputs()]),
            Self::Pattern(_) => Ok([0.; 3]),
            _ => self.rgb(&[0.; 4][..self.count()]),
        }
    }

    /// 未指定 `Decode` 時，圖片樣本最小與最大值對應的分量。索引色另依位元數決定。
    pub(crate) fn sample_range(&self, component: usize) -> [f64; 2] {
        match self {
            Self::Lab(lab) => lab.ranges().get(component).copied().unwrap_or([0., 1.]),
            _ => [0., 1.],
        }
    }

    /// 一次換算的大略步數。
    pub(crate) fn cost(&self) -> usize {
        match self {
            Self::Tint { transform, .. } => transform.cost() + 4,
            Self::Lab(_) => 8,
            _ => 1,
        }
    }

    /// 換算為 0 至 1 的 RGB。
    pub(crate) fn rgb(&self, components: &[f64]) -> Result<[f64; 3]> {
        if components.len() != self.count() {
            return Err(Error::Malformed);
        }
        match self {
            Self::Device(space) | Self::Profile(space) => {
                let mut levels = [0.; 4];
                levels[..components.len()].copy_from_slice(components);
                Ok(space.rgb(levels).map(|level| level.clamp(0., 1.)))
            }
            Self::Indexed { base, high, values } => {
                let count = base.count();
                let start = usize::from(quantize(components[0], *high)) * count;
                let entry = values.get(start..start + count).ok_or(Error::Malformed)?;
                let mut levels = [0.; MAX_COMPONENTS];
                for (index, (level, &value)) in levels.iter_mut().zip(entry).enumerate() {
                    let ratio = f64::from(value) / 255.;
                    let [low, high] = base.sample_range(index);
                    *level = low * (1. - ratio) + high * ratio;
                }
                base.rgb(&levels[..count])
            }
            Self::Tint {
                transform,
                alternate,
            } => {
                let mut levels = [0.; MAX_COMPONENTS];
                transform.eval(components, &mut levels)?;
                alternate.rgb(&levels[..transform.outputs()])
            }
            Self::Lab(lab) => Ok(lab.rgb([components[0], components[1], components[2]])),
            Self::Pattern(_) => Err(Error::Malformed),
        }
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "已限制在 0 至 255"
)]
pub(crate) fn quantize(value: f64, max: u8) -> u8 {
    value.clamp(0., f64::from(max)).round() as u8
}

fn indexed(
    resolver: &mut Resolver<'_>,
    base: ColorSpace,
    high: &Value,
    values: &Value,
) -> Result<ColorSpace> {
    let high = with_value(resolver, high, |_, value| {
        u8::try_from(value.unsigned()?).map_err(|_| Error::Malformed)
    })?;
    let len = (usize::from(high) + 1)
        .checked_mul(base.count())
        .ok_or(Error::Limit)?;
    let stream = match values {
        Value::Ref(id) => Some(resolver.dereference(*id)?),
        _ => None,
    };
    let decoded = match &stream {
        Some(object) if object.has_stream() => Some(resolver.decode_samples(object, len, 1)?),
        _ => None,
    };
    let values = match (&decoded, &stream) {
        (Some(decoded), _) => &**decoded,
        (None, Some(object)) => object.value.bytes()?,
        (None, None) => values.bytes()?,
    };
    if values.len() != len {
        return Err(Error::Malformed);
    }
    let mut palette = ManagedVec::new(&resolver.pool());
    palette.extend_from_slice(values)?;
    Ok(ColorSpace::Indexed {
        base: Box::new(base),
        high,
        values: palette,
    })
}

/// `ICCBased` 只看通道數，不讀取描述檔。
///
/// 替代色彩或數值範圍與裝置色彩不符時，數值可能是 Lab 等其他意義，因此拒絕。
fn icc(resolver: &mut Resolver<'_>, profile: &Value) -> Result<Space> {
    let profile = resolver.dereference(profile.reference()?)?;
    if !profile.has_stream() {
        return Err(Error::Malformed);
    }
    let dict = profile.value.dict()?;
    let count = with_value(resolver, required(dict, b"N")?, |_, value| value.unsigned())?;
    let result = match count {
        1 => Space::Gray,
        3 => Space::Rgb,
        4 => Space::Cmyk,
        _ => return Err(resolver.unsupported(format!("{count} 個通道的 ICC 色彩空間"))),
    };
    if let Some(range) = field(dict, b"Range") {
        let unit = with_value(resolver, range, |_, value| {
            let range = value.array()?;
            if range.len() != 2 * result.count() {
                return Err(Error::Malformed);
            }
            for pair in range.chunks_exact(2) {
                let [low, high] = [pair[0].number()?, pair[1].number()? - 1.];
                if low.abs() > 0. || high.abs() > 0. {
                    return Ok(false);
                }
            }
            Ok(true)
        })?;
        if !unit {
            return Err(resolver.unsupported("數值範圍不是 0 至 1 的 ICC 色彩空間"));
        }
    }
    if let Some(alternate) = field(dict, b"Alternate") {
        let matches = with_value(resolver, alternate, |resolver, value| {
            let family = match value {
                Value::Array(items) => items.first().ok_or(Error::Malformed)?,
                name => name,
            };
            with_value(resolver, family, |resolver, family| {
                let name = family.name()?;
                match Space::from_name(name) {
                    Some(space) => Ok(space == result),
                    None => Err(resolver.unsupported_name("ICC 的替代色彩空間", name)),
                }
            })
        })?;
        if !matches {
            return Err(Error::Malformed);
        }
    }
    Ok(result)
}
