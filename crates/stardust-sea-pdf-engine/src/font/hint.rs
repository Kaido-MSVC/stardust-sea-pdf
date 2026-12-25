//! 執行字型內的 TrueType 指令，並限制其資源。契約見 ADR-018 第 6 節。
//!
//! 上游每個程式最多執行 1,000,000 道指令，但執行中無法查詢取消，也不回報
//! 實際步數。因此在執行前先限制程式數與點數，並以兩者乘積計入文件額度。
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use skrifa::GlyphId;
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{
    DrawError, DrawSettings, Engine, Hinting, HintingInstance, HintingOptions, OutlineGlyph,
    OutlineGlyphCollection, Target,
};
use skrifa::raw::TableProvider;
use skrifa::raw::tables::glyf::{Glyf, Glyph, SimpleGlyph};
use skrifa::raw::tables::loca::Loca;

use super::embedded::Pen;
use crate::buffers::{BufferPool, Lease, ManagedVec};
use crate::syntax::object::cancelled;
use crate::{Error, Result};

/// 初始化執行字型程式與控制值程式各一次。
const SETUP_PROGRAMS: usize = 2;
/// 單一字形含部件的程式數。取消只能在字形之間生效，因此須限制單次延遲。
const MAX_PROGRAMS: usize = 16;
/// 單一字形含部件的點數。部分指令的成本與點數成正比。
const MAX_POINTS: usize = 2048;
/// 字型宣告的 twilight 點數。初始化程式也能逐點處理這些點。
const MAX_TWILIGHT: usize = 256;
/// 每個程式與點數無關的固定指令量。
const BASE_POINTS: usize = 64;
/// 單一字形含部件的指令位元組。
const MAX_CODE: usize = 65_536;
/// 走訪的部件數，含沒有指令者。
const MAX_PARTS: usize = 64;
const MAX_DEPTH: usize = 8;
/// 單一字形的暫存上限。
const MAX_SCRATCH: usize = 1 << 20;

/// 已執行字型程式與控制值程式的解譯器。同一字型共用一個實例。
pub(super) struct Interpreter {
    instance: HintingInstance,
    twilight: usize,
    lease: Lease,
}

impl std::fmt::Debug for Interpreter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Interpreter")
            .field("lease", &self.lease)
            .finish_non_exhaustive()
    }
}

/// 以每 em 單位數為字級，輸出座標因此等同字型單位。
fn size(units: u16) -> Size {
    Size::new(f32::from(units))
}

/// 上游在初始化時配置的保守上界。
///
/// 上游使用無法回報失敗的 `Vec`，因此在建立前依 `maxp` 與 `cvt` 一次預扣。
/// 每項另加 64 個元素，涵蓋上游為相容性增加的堆疊與 twilight 點。
fn footprint<'a>(font: &impl TableProvider<'a>) -> Result<usize> {
    let maxp = font.maxp().map_err(|_| Error::Malformed)?;
    let entries = |value: Option<u16>| usize::from(value.unwrap_or(0)) + 64;
    // 函式與指令定義為 16 位元組，twilight 點含兩份座標與一個旗標。
    let definitions = entries(maxp.max_function_defs()) + entries(maxp.max_instruction_defs());
    let words = entries(maxp.max_stack_elements())
        + entries(maxp.max_storage())
        + font.cvt().map_or(0, <[_]>::len);
    let twilight = entries(maxp.max_twilight_points());
    let bytes = definitions * 16 + words * 4 + twilight * 20 + size_of::<HintingInstance>();
    // `Vec` 可能多留容量，上游的實例另有一層 `Box`。
    Ok(2 * bytes + 1024)
}

/// 單一字形含全部部件的指令程式數、點數與指令位元組。
struct Survey {
    /// 依輪廓順序，每個線外控制點之後的端點是否為隱含中點。
    implied: ManagedVec<bool>,
    programs: usize,
    points: usize,
    code: usize,
    parts: usize,
}

impl Survey {
    fn list_implied(&mut self, glyph: &SimpleGlyph<'_>) -> Result<()> {
        let mut points = glyph.points();
        let mut start = 0;
        for end in glyph.end_pts_of_contours() {
            let next = usize::from(end.get()) + 1;
            let length = next.checked_sub(start).ok_or(Error::Malformed)?;
            let mut first = None;
            let mut before = true;
            for point in points.by_ref().take(length) {
                if !before {
                    self.implied.push(!point.on_curve)?;
                }
                first.get_or_insert(point.on_curve);
                before = point.on_curve;
            }
            if let (Some(first), false) = (first, before) {
                self.implied.push(!first)?;
            }
            start = next;
        }
        Ok(())
    }

    fn visit(
        &mut self,
        (loca, glyf): (&Loca<'_>, &Glyf<'_>),
        gid: GlyphId,
        depth: usize,
        cancel: &AtomicBool,
    ) -> Result<()> {
        cancelled(cancel)?;
        self.parts += 1;
        // 巢狀過深的組合字形是循環參照。
        if depth > MAX_DEPTH {
            return Err(Error::Malformed);
        }
        if self.parts > MAX_PARTS {
            return Err(Error::Limit);
        }
        let Some(glyph) = loca.get_glyf(gid, glyf).map_err(|_| Error::Malformed)? else {
            return Ok(());
        };
        let code = match &glyph {
            Glyph::Simple(simple) => {
                self.points += simple.num_points();
                if self.points > MAX_POINTS {
                    return Err(Error::Limit);
                }
                self.list_implied(simple)?;
                simple.instructions().len()
            }
            Glyph::Composite(composite) => {
                for (part, _) in composite.component_glyphs_and_flags() {
                    self.visit((loca, glyf), part.into(), depth + 1, cancel)?;
                }
                composite.instructions().map_or(0, <[u8]>::len)
            }
        };
        self.programs += usize::from(code != 0);
        self.code += code;
        if self.programs > MAX_PROGRAMS || self.points > MAX_POINTS || self.code > MAX_CODE {
            return Err(Error::Limit);
        }
        Ok(())
    }
}

/// 上游的錯誤不得忽略，也不得改用未執行指令的輪廓。
///
/// 上游沒有公開指令錯誤的種類，因此超出步數與損壞的指令都回報 `Malformed`。
fn failure(error: &DrawError) -> Error {
    match error {
        DrawError::TooManyPoints(_) | DrawError::InsufficientMemory => Error::Limit,
        _ => Error::Malformed,
    }
}

impl Interpreter {
    pub(super) fn new<'a>(
        font: &impl TableProvider<'a>,
        outlines: &OutlineGlyphCollection<'a>,
        units: u16,
        pool: &Rc<BufferPool>,
        cancel: &AtomicBool,
    ) -> Result<Self> {
        cancelled(cancel)?;
        let twilight = font
            .maxp()
            .map_err(|_| Error::Malformed)?
            .max_twilight_points()
            .map_or(0, usize::from);
        if twilight > MAX_TWILIGHT {
            return Err(Error::Limit);
        }
        let lease = Lease::reserve(pool, footprint(font)?)?;
        let options = HintingOptions {
            engine: Engine::Interpreter,
            target: Target::Mono,
        };
        let instance = pool
            .interpret(SETUP_PROGRAMS * (twilight + BASE_POINTS), || {
                HintingInstance::new(outlines, size(units), LocationRef::default(), options)
            })?
            .map_err(|error| failure(&error))?;
        cancelled(cancel)?;
        // 控制值程式可停用指令。此時上游會交付未定位的輪廓。
        if !instance.is_enabled() {
            return Err(Error::Unsupported);
        }
        Ok(Self {
            instance,
            twilight,
            lease,
        })
    }

    /// 執行字形指令並輸出輪廓。任何指令錯誤都使整個字形失敗。
    pub(super) fn draw<'a>(
        &self,
        font: &impl TableProvider<'a>,
        outline: &OutlineGlyph<'a>,
        pen: &mut Pen<'_>,
        pool: &Rc<BufferPool>,
        cancel: &AtomicBool,
    ) -> Result<()> {
        let mut survey = Survey {
            implied: ManagedVec::new(pool),
            programs: 0,
            points: 0,
            code: 0,
            parts: 0,
        };
        let tables = (
            &font.loca(None).map_err(|_| Error::Malformed)?,
            &font.glyf().map_err(|_| Error::Malformed)?,
        );
        survey.visit(tables, outline.glyph_id(), 0, cancel)?;
        #[cfg(test)]
        if std::env::var_os("P3_HINT_TRACE").is_some() {
            println!(
                "hint twilight={:?} gid={} parts={} programs={} points={} code={} scratch={} instance={}",
                font.maxp().ok().and_then(|m| m.max_twilight_points()),
                outline.glyph_id(),
                survey.parts,
                survey.programs,
                survey.points,
                survey.code,
                outline.draw_memory_size(Hinting::Embedded),
                footprint(font)?
            );
        }
        let bytes = outline.draw_memory_size(Hinting::Embedded);
        if bytes > MAX_SCRATCH {
            return Err(Error::Limit);
        }
        let mut scratch = ManagedVec::new(pool);
        scratch.reserve_total(bytes)?;
        scratch.resize(bytes, 0)?;
        pen.expect_implied(survey.implied);
        let settings = DrawSettings::hinted(&self.instance, true).with_memory(Some(&mut scratch));
        let points = survey.points + self.twilight + BASE_POINTS;
        pool.interpret(survey.programs * points, || outline.draw(settings, pen))?
            .map_err(|error| failure(&error))?;
        cancelled(cancel)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use skrifa::{FontRef, MetadataProvider};

    use super::*;
    use crate::content::PathSegment;

    const UNITS: u16 = 1000;
    const POOL: usize = 8 << 20;

    /// 測試字型的程式。`points` 是單一輪廓的點數。
    #[derive(Clone, Copy)]
    struct Programs<'a> {
        font: &'a [u8],
        control: &'a [u8],
        glyph: &'a [u8],
        points: u16,
        stack: u16,
    }

    const PLAIN: Programs<'_> = Programs {
        font: &[],
        control: &[],
        glyph: &[],
        points: 3,
        stack: 64,
    };

    fn words(values: &[u16]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_be_bytes()).collect()
    }

    /// 只含一個字形的最小 TrueType 字型。各點沿對角線排列，最後一點位於右側。
    fn build(programs: Programs<'_>) -> Vec<u8> {
        let mut glyf = words(&[1, 0, 0, 1000, 1000, programs.points - 1]);
        glyf.extend(u16::try_from(programs.glyph.len()).unwrap().to_be_bytes());
        glyf.extend(programs.glyph);
        // 旗標 0x37：線上點，x 與 y 皆為正的單位元組位移。
        glyf.extend(std::iter::repeat_n(0x37, usize::from(programs.points)));
        glyf.extend((0..programs.points).map(|i| u8::from(i % 2 != 0)));
        glyf.extend((0..programs.points).map(|i| u8::from(i % 3 == 0)));
        glyf.resize(glyf.len().next_multiple_of(4), 0);
        let mut head = vec![0; 54];
        head[18..20].copy_from_slice(&UNITS.to_be_bytes());
        head[51] = 1; // 長格式 loca
        let mut maxp = words(&[1, 0, 1, programs.points, 1, 0, 0, 2, 4, 8, 8, 0]);
        maxp.extend(words(&[programs.stack, 0, 0, 0]));
        let mut hhea = vec![0; 36];
        hhea[35] = 1;
        let size = u32::try_from(glyf.len()).unwrap();
        let tables: [(&[u8; 4], Vec<u8>); 9] = [
            (b"cvt ", words(&[0; 4])),
            (b"fpgm", programs.font.to_vec()),
            (b"glyf", glyf),
            (b"head", head),
            (b"hhea", hhea),
            (b"hmtx", words(&[500, 0])),
            (
                b"loca",
                [0, size].iter().flat_map(|v| v.to_be_bytes()).collect(),
            ),
            (b"maxp", maxp),
            (b"prep", programs.control.to_vec()),
        ];
        let mut directory = vec![0, 1, 0, 0];
        directory.extend(words(&[9, 128, 3, 16]));
        let mut payload = Vec::new();
        for (tag, data) in &tables {
            let offset = u32::try_from(12 + 16 * tables.len() + payload.len()).unwrap();
            directory.extend(*tag);
            directory.extend([0; 4]);
            directory.extend(offset.to_be_bytes());
            directory.extend(u32::try_from(data.len()).unwrap().to_be_bytes());
            payload.extend(data);
            payload.resize(payload.len().next_multiple_of(4), 0);
        }
        directory.extend(payload);
        directory
    }

    fn first_x(data: &[u8], pool: &Rc<BufferPool>, cancel: &AtomicBool) -> Result<f64> {
        let font = FontRef::new(data).expect("測試字型");
        let outlines = font.outline_glyphs();
        let engine = Interpreter::new(&font, &outlines, UNITS, pool, cancel)?;
        if pool.usage().live == 0 {
            // 解譯器必須預扣記憶體。
            return Err(Error::InvalidGeometry);
        }
        let glyph = outlines.get(GlyphId::new(0)).expect("字形");
        let mut pen = Pen::new(pool, cancel);
        engine.draw(&font, &glyph, &mut pen, pool, cancel)?;
        match pen.segments().first() {
            Some(PathSegment::Move([x, _])) => Ok(*x),
            _ => Err(Error::InvalidGeometry),
        }
    }

    fn run(programs: Programs<'_>) -> Result<f64> {
        let pool = BufferPool::new(POOL);
        let result = first_x(&build(programs), &pool, &AtomicBool::new(false));
        if pool.usage().live == 0 {
            result
        } else {
            // 資源必須全部歸還。
            Err(Error::InvalidGeometry)
        }
    }

    /// 將第 0 點沿 x 軸移動一個單位。
    const SHIFT: [u8; 4] = [0xb1, 0, 64, 0x38];
    /// 往回跳到自己前面的 PUSHW，形成無窮迴圈。
    const FOREVER: [u8; 4] = [0xb8, 0xff, 0xfd, 0x1c];

    #[test]
    fn instructions_move_points() {
        assert_eq!(run(PLAIN), Ok(0.));
        assert_eq!(
            run(Programs {
                glyph: &SHIFT,
                ..PLAIN
            }),
            Ok(1.)
        );
    }

    #[test]
    fn failing_programs_never_yield_an_outline() {
        // 空堆疊取值、截斷的常數、未定義函式、無窮迴圈。
        let broken: [&[u8]; 4] = [&[0x21], &[0xb1, 0], &[0xb0, 5, 0x2b], &FOREVER];
        for glyph in broken {
            // 先移動一點，確認做到一半的結果也不會交付。
            let code = [&SHIFT, glyph].concat();
            let result = run(Programs {
                glyph: &code,
                ..PLAIN
            });
            assert_eq!(result, Err(Error::Malformed), "{glyph:x?}");
        }
        for (font, control) in [(&FOREVER[..], &[][..]), (&[], &FOREVER)] {
            let result = run(Programs {
                font,
                control,
                ..PLAIN
            });
            assert_eq!(result, Err(Error::Malformed));
        }
    }

    #[test]
    fn control_program_cannot_silently_disable_instructions() {
        // INSTCTRL 選擇器 1、值 1：停用字形指令。
        let result = run(Programs {
            control: &[0xb1, 1, 1, 0x8e],
            glyph: &SHIFT,
            ..PLAIN
        });
        assert_eq!(result, Err(Error::Unsupported));
    }

    #[test]
    fn budgets_and_cancellation_release_everything() {
        let data = build(Programs {
            glyph: &SHIFT,
            ..PLAIN
        });
        let quiet = AtomicBool::new(false);
        // 逐步放寬記憶體，直到成功。不足時一律是 Limit。
        let mut failures = 0;
        for size in (0..).step_by(512) {
            let pool = BufferPool::new(size);
            let result = first_x(&data, &pool, &quiet);
            assert_eq!(pool.usage().live, 0);
            if result.is_ok() {
                break;
            }
            assert_eq!(result, Err(Error::Limit));
            failures += 1;
        }
        assert!(failures > 1);

        let huge = build(Programs {
            stack: u16::MAX,
            ..PLAIN
        });
        let pool = BufferPool::new(400_000);
        assert_eq!(first_x(&huge, &pool, &quiet), Err(Error::Limit));

        // 指令量跨字形累計，且不歸還。
        let pool = BufferPool::new(POOL);
        // 初始化與一個字形之後，餘額不足以再次初始化。
        let once = 2 * (4 + BASE_POINTS) + 3 + 4 + BASE_POINTS;
        pool.interpret(crate::buffers::MAX_INTERPRETED - once, || ())
            .expect("額度內");
        assert_eq!(first_x(&data, &pool, &quiet), Ok(1.));
        assert_eq!(first_x(&data, &pool, &quiet), Err(Error::Limit));

        let pool = BufferPool::new(POOL);
        quiet.store(true, Ordering::Relaxed);
        assert_eq!(first_x(&data, &pool, &quiet), Err(Error::Cancelled));
        assert_eq!(pool.usage().live, 0);
    }

    #[test]
    fn oversized_glyphs_are_rejected_before_running() {
        let points = u16::try_from(MAX_POINTS + 1).unwrap();
        let result = run(Programs {
            points,
            glyph: &FOREVER,
            ..PLAIN
        });
        assert_eq!(result, Err(Error::Limit));
    }

    /// 上游無法中途取消，因此量測單一程式的最壞延遲。
    #[test]
    #[ignore = "量測用"]
    fn worst_single_program() {
        for points in [64, 256, 1024, 2048] {
            // 反覆執行與點數成正比的 IUP，直到用完指令額度。
            let mut code = vec![0x30; 1000];
            code.extend([0xb8]);
            code.extend((-1003_i16).to_be_bytes());
            code.push(0x1c);
            let data = build(Programs {
                points,
                glyph: &code,
                ..PLAIN
            });
            let pool = BufferPool::new(POOL);
            let start = std::time::Instant::now();
            let result = first_x(&data, &pool, &AtomicBool::new(false));
            println!(
                "points={points} {result:?} ms={}",
                start.elapsed().as_millis()
            );
        }
    }
}
