//! PDF 函式（ISO 32000-1 §7.10）：取樣、指數內插、拼接與 `PostScript` 計算子集。
//!
//! 計算子集沒有迴圈，因此執行步數不超過指令數。巢狀深度、函式總數與堆疊均有上限。

use crate::buffers::ManagedVec;
use crate::filters::Decoded;
use crate::font::with_value;
use crate::syntax::is_pdf_whitespace;
use crate::syntax::object::{Dict, Value, field, push, required};
use crate::syntax::resolver::Resolver;
use crate::{Error, Result};

/// 輸入或輸出的分量上限。
pub(crate) const MAX_COMPONENTS: usize = 32;
/// 取樣函式的輸入上限。內插須走訪 2ᵐ 個角點。
const MAX_SAMPLED_INPUTS: usize = 8;
const MAX_DEPTH: usize = 8;
/// 單一定義展開後的函式總數，防止共用子函式的拼接成倍展開。
const MAX_PARTS: usize = 1024;
const MAX_OPS: usize = 4096;
const MAX_BLOCKS: usize = 32;
const MAX_STACK: usize = 100;

type Interval = [f64; 2];

#[derive(Debug)]
pub(crate) struct Function {
    domain: Vec<Interval>,
    range: Vec<Interval>,
    outputs: usize,
    /// 一次求值的大略步數，供呼叫端扣除工作量。
    cost: usize,
    body: Body,
}

#[derive(Debug)]
enum Body {
    Sampled {
        size: Vec<usize>,
        encode: Vec<Interval>,
        decode: Vec<Interval>,
        bits: usize,
        samples: ManagedVec<u8>,
    },
    Power {
        low: Vec<f64>,
        high: Vec<f64>,
        exponent: f64,
    },
    Stitched {
        parts: Vec<Function>,
        bounds: Vec<f64>,
        encode: Vec<Interval>,
    },
    Program(Vec<Op>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Item {
    Number(f64),
    Flag(bool),
}

#[derive(Debug, Clone, Copy)]
enum Op {
    Push(Item),
    /// 條件為否時略過之後的指令數。
    Unless(usize),
    Skip(usize),
    Call(&'static str),
}

const CALLS: [&str; 40] = [
    "abs", "add", "atan", "ceiling", "cos", "cvi", "cvr", "div", "exp", "floor", "idiv", "ln",
    "log", "mod", "mul", "neg", "round", "sin", "sqrt", "sub", "truncate", "and", "bitshift", "eq",
    "ge", "gt", "le", "lt", "ne", "not", "or", "xor", "copy", "dup", "exch", "index", "pop",
    "roll", "true", "false",
];

fn numbers(resolver: &mut Resolver<'_>, dict: &Dict, key: &[u8]) -> Result<Option<Vec<f64>>> {
    let Some(value) = field(dict, key) else {
        return Ok(None);
    };
    with_value(resolver, value, |resolver, value| {
        let items = value.array()?;
        if items.len() > 2 * MAX_PARTS {
            return Err(Error::Limit);
        }
        let mut output = Vec::new();
        for item in items {
            let number = with_value(resolver, item, |_, value| value.number())?;
            push(&mut output, number)?;
        }
        Ok(Some(output))
    })
}

fn intervals(
    resolver: &mut Resolver<'_>,
    dict: &Dict,
    key: &[u8],
) -> Result<Option<Vec<Interval>>> {
    let Some(values) = numbers(resolver, dict, key)? else {
        return Ok(None);
    };
    if values.len() % 2 != 0 {
        return Err(Error::Malformed);
    }
    Ok(Some(
        values
            .chunks_exact(2)
            .map(|pair| [pair[0], pair[1]])
            .collect(),
    ))
}

fn clamp(value: f64, [low, high]: Interval) -> f64 {
    value.max(low).min(high)
}

/// 將 `value` 由 `from` 線性換算到 `to`。`from` 沒有寬度時取 `to` 的起點。
fn interpolate(value: f64, from: Interval, to: Interval) -> f64 {
    let width = from[1] - from[0];
    if width == 0. {
        to[0]
    } else {
        to[0] + (value - from[0]) * (to[1] - to[0]) / width
    }
}

impl Function {
    pub(crate) fn parse(resolver: &mut Resolver<'_>, value: &Value) -> Result<Self> {
        Self::nested(resolver, value, 0, &mut MAX_PARTS.clone())
    }

    /// 單一函式，或各提供一個輸出的函式陣列。
    pub(crate) fn parse_set(resolver: &mut Resolver<'_>, value: &Value) -> Result<Vec<Self>> {
        let array = match value {
            Value::Ref(id) => {
                let object = resolver.dereference(*id)?;
                (!object.has_stream()).then_some(object.value)
            }
            _ => None,
        };
        let Value::Array(items) = array.as_deref().unwrap_or(value) else {
            return Ok(vec![Self::parse(resolver, value)?]);
        };
        if items.is_empty() || items.len() > MAX_COMPONENTS {
            return Err(Error::Malformed);
        }
        let mut parts = MAX_PARTS;
        let mut set = Vec::new();
        for item in items {
            push(&mut set, Self::nested(resolver, item, 0, &mut parts)?)?;
        }
        Ok(set)
    }

    fn nested(
        resolver: &mut Resolver<'_>,
        value: &Value,
        depth: usize,
        parts: &mut usize,
    ) -> Result<Self> {
        // 循環參照必定超過深度。
        if depth >= MAX_DEPTH {
            return Err(Error::Malformed);
        }
        *parts = parts.checked_sub(1).ok_or(Error::Limit)?;
        let object = match value {
            Value::Ref(id) => Some(resolver.dereference(*id)?),
            _ => None,
        };
        let dict = object
            .as_ref()
            .map_or(value, |object| &object.value)
            .dict()?;
        let domain = intervals(resolver, dict, b"Domain")?.ok_or(Error::Malformed)?;
        let range = intervals(resolver, dict, b"Range")?.unwrap_or_default();
        let ordered = |list: &[Interval]| list.iter().all(|[low, high]| low <= high);
        if domain.is_empty()
            || domain.len() > MAX_COMPONENTS
            || range.len() > MAX_COMPONENTS
            || !ordered(&domain)
            || !ordered(&range)
        {
            return Err(Error::Malformed);
        }
        let kind = with_value(resolver, required(dict, b"FunctionType")?, |_, value| {
            value.int()
        })?;
        let stream = || {
            object
                .as_ref()
                .filter(|object| object.has_stream() && !range.is_empty())
                .ok_or(Error::Malformed)
        };
        let (body, outputs, cost) = match kind {
            0 => {
                let samples = match resolver.decode(stream()?)? {
                    Decoded::Owned(samples) => samples,
                    Decoded::Borrowed(bytes) => {
                        let mut samples = ManagedVec::new(&resolver.pool());
                        samples.extend_from_slice(bytes)?;
                        samples
                    }
                };
                let body = sampled(resolver, dict, domain.len(), &range, samples)?;
                (body, range.len(), range.len() << domain.len())
            }
            2 => {
                let low = numbers(resolver, dict, b"C0")?.unwrap_or_else(|| vec![0.]);
                let high = numbers(resolver, dict, b"C1")?.unwrap_or_else(|| vec![1.]);
                let exponent =
                    with_value(resolver, required(dict, b"N")?, |_, value| value.number())?;
                let count = low.len();
                if domain.len() != 1
                    || count == 0
                    || count > MAX_COMPONENTS
                    || count != high.len()
                    || (domain[0][0] < 0. && exponent.fract() != 0.)
                    || (domain[0][0] <= 0. && domain[0][1] >= 0. && exponent < 0.)
                {
                    return Err(Error::Malformed);
                }
                let body = Body::Power {
                    low,
                    high,
                    exponent,
                };
                (body, count, count)
            }
            3 => stitched(resolver, dict, &domain, depth, parts)?,
            4 => {
                let code = resolver.decode(stream()?)?;
                let ops = compile(&code)?;
                let cost = ops.len();
                (Body::Program(ops), range.len(), cost)
            }
            _ => return Err(resolver.unsupported(format!("函式類型 {kind}"))),
        };
        if !range.is_empty() && range.len() != outputs {
            return Err(Error::Malformed);
        }
        Ok(Self {
            domain,
            range,
            outputs,
            cost: cost + 1,
            body,
        })
    }

    pub(crate) fn inputs(&self) -> usize {
        self.domain.len()
    }

    pub(crate) fn outputs(&self) -> usize {
        self.outputs
    }

    pub(crate) fn cost(&self) -> usize {
        self.cost
    }

    /// 將結果寫入 `output` 的前 `outputs()` 個位置。
    pub(crate) fn eval(&self, input: &[f64], output: &mut [f64]) -> Result<()> {
        let output = output.get_mut(..self.outputs).ok_or(Error::Malformed)?;
        if input.len() != self.domain.len() {
            return Err(Error::Malformed);
        }
        let mut clamped = [0.; MAX_COMPONENTS];
        for ((slot, &value), &domain) in clamped.iter_mut().zip(input).zip(&self.domain) {
            *slot = clamp(value, domain);
        }
        let input = &clamped[..input.len()];
        match &self.body {
            Body::Sampled {
                size,
                encode,
                decode,
                bits,
                samples,
            } => {
                let grid = Grid {
                    domain: &self.domain,
                    size,
                    encode,
                    bits: *bits,
                    samples,
                };
                grid.interpolate(input, output)?;
                for (value, &decode) in output.iter_mut().zip(decode) {
                    *value = interpolate(*value, [0., 1.], decode);
                }
            }
            Body::Power {
                low,
                high,
                exponent,
            } => {
                let weight = input[0].powf(*exponent);
                for ((slot, low), high) in output.iter_mut().zip(low).zip(high) {
                    *slot = low + weight * (high - low);
                }
            }
            Body::Stitched {
                parts,
                bounds,
                encode,
            } => {
                let x = input[0];
                let last = parts.len() - 1;
                let index = bounds.iter().take_while(|&&bound| x >= bound).count();
                let index = index.min(last);
                let low = if index == 0 {
                    self.domain[0][0]
                } else {
                    bounds[index - 1]
                };
                let high = bounds.get(index).copied().unwrap_or(self.domain[0][1]);
                parts[index].eval(&[interpolate(x, [low, high], encode[index])], output)?;
            }
            Body::Program(ops) => execute(ops, input, output)?,
        }
        for (value, &range) in output.iter_mut().zip(&self.range) {
            *value = clamp(*value, range);
        }
        if output.iter().all(|value| value.is_finite()) {
            Ok(())
        } else {
            Err(Error::Malformed)
        }
    }
}

fn sampled(
    resolver: &mut Resolver<'_>,
    dict: &Dict,
    inputs: usize,
    range: &[Interval],
    samples: ManagedVec<u8>,
) -> Result<Body> {
    if inputs > MAX_SAMPLED_INPUTS {
        return Err(Error::Limit);
    }
    let size = with_value(resolver, required(dict, b"Size")?, |_, value| {
        value
            .array()?
            .iter()
            .map(Value::unsigned)
            .collect::<Result<Vec<_>>>()
    })?;
    let bits = with_value(resolver, required(dict, b"BitsPerSample")?, |_, value| {
        value.unsigned()
    })?;
    if size.len() != inputs || !matches!(bits, 1 | 2 | 4 | 8 | 12 | 16 | 24 | 32) {
        return Err(Error::Malformed);
    }
    let mut total = range.len().checked_mul(bits).ok_or(Error::Limit)?;
    let mut spans = Vec::new();
    for &count in &size {
        if count == 0 {
            return Err(Error::Malformed);
        }
        total = total.checked_mul(count).ok_or(Error::Limit)?;
        let last = u32::try_from(count - 1).map_err(|_| Error::Limit)?;
        push(&mut spans, [0., f64::from(last)])?;
    }
    let encode = intervals(resolver, dict, b"Encode")?.unwrap_or(spans);
    let decode = intervals(resolver, dict, b"Decode")?.unwrap_or_else(|| range.to_vec());
    if encode.len() != inputs || decode.len() != range.len() || samples.len() < total.div_ceil(8) {
        return Err(Error::Malformed);
    }
    Ok(Body::Sampled {
        size,
        encode,
        decode,
        bits,
        samples,
    })
}

fn stitched(
    resolver: &mut Resolver<'_>,
    dict: &Dict,
    domain: &[Interval],
    depth: usize,
    limit: &mut usize,
) -> Result<(Body, usize, usize)> {
    let bounds = numbers(resolver, dict, b"Bounds")?.ok_or(Error::Malformed)?;
    let encode = intervals(resolver, dict, b"Encode")?.ok_or(Error::Malformed)?;
    let parts = with_value(
        resolver,
        required(dict, b"Functions")?,
        |resolver, value| {
            let mut parts = Vec::new();
            for item in value.array()? {
                push(
                    &mut parts,
                    Function::nested(resolver, item, depth + 1, limit)?,
                )?;
            }
            Ok(parts)
        },
    )?;
    let &[[low, high]] = domain else {
        return Err(Error::Malformed);
    };
    let outputs = parts.first().ok_or(Error::Malformed)?.outputs;
    let mut before = low;
    for &bound in &bounds {
        if !(before..=high).contains(&bound) {
            return Err(Error::Malformed);
        }
        before = bound;
    }
    if bounds.len() + 1 != parts.len()
        || encode.len() != parts.len()
        || parts
            .iter()
            .any(|part| part.outputs != outputs || part.inputs() != 1)
    {
        return Err(Error::Malformed);
    }
    let cost = parts.iter().map(Function::cost).max().unwrap_or(0) + parts.len();
    let body = Body::Stitched {
        parts,
        bounds,
        encode,
    };
    Ok((body, outputs, cost))
}

struct Grid<'a> {
    domain: &'a [Interval],
    size: &'a [usize],
    encode: &'a [Interval],
    bits: usize,
    samples: &'a [u8],
}

impl Grid<'_> {
    /// 多線性內插，結果為 0 至 1。
    fn interpolate(&self, input: &[f64], output: &mut [f64]) -> Result<()> {
        let mut low = [0_usize; MAX_SAMPLED_INPUTS];
        let mut part = [0.; MAX_SAMPLED_INPUTS];
        for (axis, &value) in input.iter().enumerate() {
            let last = u32::try_from(self.size[axis] - 1).map_err(|_| Error::Limit)?;
            let position = interpolate(value, self.domain[axis], self.encode[axis]);
            let position = clamp(position, [0., f64::from(last)]);
            low[axis] = whole(position).min(self.size[axis] - 1);
            part[axis] = position.fract();
        }
        output.fill(0.);
        let channels = output.len();
        for corner in 0..1_usize << input.len() {
            let mut weight = 1.;
            let mut index = 0;
            let mut stride = 1;
            for axis in 0..input.len() {
                let upper = corner >> axis & 1;
                weight *= if upper == 1 {
                    part[axis]
                } else {
                    1. - part[axis]
                };
                index += stride * (low[axis] + upper).min(self.size[axis] - 1);
                stride *= self.size[axis];
            }
            if weight == 0. {
                continue;
            }
            for (channel, slot) in output.iter_mut().enumerate() {
                *slot += weight * self.sample(index * channels + channel)?;
            }
        }
        Ok(())
    }

    fn sample(&self, index: usize) -> Result<f64> {
        let start = index.checked_mul(self.bits).ok_or(Error::Limit)?;
        let mut value = 0_u64;
        let byte = |at: usize| self.samples.get(at).copied().ok_or(Error::Malformed);
        if self.bits < 8 {
            let shift = 8 - self.bits - start % 8;
            value = u64::from(byte(start / 8)? >> shift) & ((1 << self.bits) - 1);
        } else {
            for bit in (start..start + self.bits).step_by(4) {
                let nibble = byte(bit / 8)? >> (4 - bit % 8) & 15;
                value = value << 4 | u64::from(nibble);
            }
        }
        let value = u32::try_from(value).map_err(|_| Error::Malformed)?;
        let max = u32::MAX >> (32 - self.bits);
        Ok(f64::from(value) / f64::from(max))
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "呼叫端已限制為非負且不超過格點數"
)]
fn whole(value: f64) -> usize {
    value as usize
}

/// 將計算子集編成線性指令。`if` 與 `ifelse` 只會向前跳。
fn compile(code: &[u8]) -> Result<Vec<Op>> {
    // 每個元素是尚未結束的區塊，以及已完成、等待 `if` 或 `ifelse` 的區塊。
    let mut open: Vec<(Vec<Op>, Vec<Vec<Op>>)> = Vec::new();
    let mut total = 0_usize;
    let mut rest = code;
    let mut finished = None;
    while let Some(token) = token(&mut rest) {
        total += 1;
        if total > MAX_OPS {
            return Err(Error::Limit);
        }
        if finished.is_some() {
            return Err(Error::Malformed);
        }
        if token == b"{" {
            if open.len() >= MAX_BLOCKS {
                return Err(Error::Limit);
            }
            push(&mut open, Default::default())?;
            continue;
        }
        if token == b"}" {
            let (ops, waiting) = open.pop().ok_or(Error::Malformed)?;
            if !waiting.is_empty() {
                return Err(Error::Malformed);
            }
            match open.last_mut() {
                Some((_, waiting)) if waiting.len() < 2 => push(waiting, ops)?,
                Some(_) => return Err(Error::Malformed),
                None => finished = Some(ops),
            }
            continue;
        }
        let (ops, waiting) = open.last_mut().ok_or(Error::Malformed)?;
        match (token, std::mem::take(waiting).as_mut_slice()) {
            (b"if", [then]) => {
                push(ops, Op::Unless(then.len()))?;
                ops.append(then);
            }
            (b"ifelse", [then, other]) => {
                push(ops, Op::Unless(then.len() + 1))?;
                ops.append(then);
                push(ops, Op::Skip(other.len()))?;
                ops.append(other);
            }
            (token, []) => {
                let text = std::str::from_utf8(token).map_err(|_| Error::Malformed)?;
                let op = if let Some(name) = CALLS.iter().find(|&&name| name == text) {
                    match *name {
                        "true" => Op::Push(Item::Flag(true)),
                        "false" => Op::Push(Item::Flag(false)),
                        name => Op::Call(name),
                    }
                } else {
                    let value = text.parse::<f64>().ok().filter(|value| value.is_finite());
                    Op::Push(Item::Number(value.ok_or(Error::Malformed)?))
                };
                push(ops, op)?;
            }
            _ => return Err(Error::Malformed),
        }
    }
    finished.ok_or(Error::Malformed)
}

fn token<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    loop {
        let skip = rest.iter().take_while(|&&b| is_pdf_whitespace(b)).count();
        *rest = &rest[skip..];
        if rest.first() != Some(&b'%') {
            break;
        }
        let line = rest.iter().take_while(|b| !b"\r\n".contains(b)).count();
        *rest = &rest[line..];
    }
    let length = match rest.first()? {
        b'{' | b'}' => 1,
        _ => rest
            .iter()
            .take_while(|&&b| !is_pdf_whitespace(b) && !b"{}%".contains(&b))
            .count(),
    };
    let (token, tail) = rest.split_at(length);
    *rest = tail;
    Some(token)
}

struct Stack {
    items: [Item; MAX_STACK],
    len: usize,
}

impl Stack {
    fn push(&mut self, item: Item) -> Result<()> {
        *self.items.get_mut(self.len).ok_or(Error::Limit)? = item;
        self.len += 1;
        Ok(())
    }

    fn pop(&mut self) -> Result<Item> {
        self.len = self.len.checked_sub(1).ok_or(Error::Malformed)?;
        Ok(self.items[self.len])
    }

    fn number(&mut self) -> Result<f64> {
        match self.pop()? {
            Item::Number(value) => Ok(value),
            Item::Flag(_) => Err(Error::Malformed),
        }
    }

    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        reason = "先確認為 32 位元範圍內的整數"
    )]
    fn integer(&mut self) -> Result<i64> {
        let value = self.number()?;
        if value.fract() == 0. && value.abs() <= 4_294_967_296. {
            Ok(value as i64)
        } else {
            Err(Error::Malformed)
        }
    }

    fn count(&mut self) -> Result<usize> {
        let count = usize::try_from(self.integer()?).map_err(|_| Error::Malformed)?;
        if count <= self.len {
            Ok(count)
        } else {
            Err(Error::Malformed)
        }
    }

    fn put(&mut self, value: f64) -> Result<()> {
        if value.is_finite() {
            self.push(Item::Number(value))
        } else {
            Err(Error::Malformed)
        }
    }

    fn put_integer(&mut self, value: i64) -> Result<()> {
        // PostScript 整數為 32 位元，溢位時取低位。
        let [a, b, c, d, ..] = value.to_le_bytes();
        self.put(f64::from(i32::from_le_bytes([a, b, c, d])))
    }

    fn call(&mut self, name: &str) -> Result<()> {
        match name {
            "copy" => {
                let count = self.count()?;
                for _ in 0..count {
                    self.push(self.items[self.len - count])?;
                }
            }
            "index" => {
                let depth = self.count()?;
                let at = self.len.checked_sub(depth + 1).ok_or(Error::Malformed)?;
                self.push(self.items[at])?;
            }
            "roll" => {
                let shift = self.integer()?;
                let count = self.count()?;
                if count > 0 {
                    let size = i64::try_from(count).map_err(|_| Error::Limit)?;
                    let shift =
                        usize::try_from(shift.rem_euclid(size)).map_err(|_| Error::Limit)?;
                    self.items[self.len - count..self.len].rotate_right(shift);
                }
            }
            "dup" => {
                let item = self.pop()?;
                self.push(item)?;
                self.push(item)?;
            }
            "exch" => {
                let (top, below) = (self.pop()?, self.pop()?);
                self.push(top)?;
                self.push(below)?;
            }
            "pop" => {
                self.pop()?;
            }
            "eq" | "ne" => {
                let same = self.pop()? == self.pop()?;
                self.push(Item::Flag(same == (name == "eq")))?;
            }
            "and" | "or" | "xor" => self.logic(name)?,
            "not" => {
                let item = match self.pop()? {
                    Item::Flag(flag) => Item::Flag(!flag),
                    item @ Item::Number(_) => {
                        self.push(item)?;
                        let value = self.integer()?;
                        return self.put_integer(!value);
                    }
                };
                self.push(item)?;
            }
            "add" | "sub" | "mul" | "div" | "atan" | "exp" | "ge" | "gt" | "le" | "lt" => {
                self.binary(name)?;
            }
            "idiv" | "mod" | "bitshift" => {
                let (b, a) = (self.integer()?, self.integer()?);
                let value = match name {
                    "idiv" => a.checked_div(b),
                    "mod" => a.checked_rem(b),
                    _ => {
                        let by = u32::try_from(b.unsigned_abs()).unwrap_or(u32::MAX);
                        // 只看低 32 位元，且右移補零。
                        let bits = u32::try_from(a & 0xffff_ffff).unwrap_or(0);
                        let moved = if b >= 0 {
                            bits.checked_shl(by)
                        } else {
                            bits.checked_shr(by)
                        };
                        Some(i64::from(moved.unwrap_or(0)))
                    }
                };
                self.put_integer(value.ok_or(Error::Malformed)?)?;
            }
            _ => {
                let x = self.number()?;
                self.put(match name {
                    "abs" => x.abs(),
                    "ceiling" => x.ceil(),
                    "cos" => x.to_radians().cos(),
                    "cvi" | "truncate" => x.trunc(),
                    "cvr" => x,
                    "floor" => x.floor(),
                    "ln" => x.ln(),
                    "log" => x.log10(),
                    "neg" => -x,
                    // 恰在中間時取較大的整數。
                    "round" => (x + 0.5).floor(),
                    "sin" => x.to_radians().sin(),
                    "sqrt" => x.sqrt(),
                    _ => return Err(Error::Malformed),
                })?;
            }
        }
        Ok(())
    }

    fn logic(&mut self, name: &str) -> Result<()> {
        let (b, a) = (self.pop()?, self.pop()?);
        if let (Item::Flag(a), Item::Flag(b)) = (a, b) {
            return self.push(Item::Flag(match name {
                "and" => a && b,
                "or" => a || b,
                _ => a != b,
            }));
        }
        self.push(a)?;
        self.push(b)?;
        let (b, a) = (self.integer()?, self.integer()?);
        self.put_integer(match name {
            "and" => a & b,
            "or" => a | b,
            _ => a ^ b,
        })
    }

    fn binary(&mut self, name: &str) -> Result<()> {
        let (b, a) = (self.number()?, self.number()?);
        let flag = match name {
            "ge" => a >= b,
            "gt" => a > b,
            "le" => a <= b,
            "lt" => a < b,
            _ => {
                return self.put(match name {
                    "add" => a + b,
                    "sub" => a - b,
                    "mul" => a * b,
                    "div" => a / b,
                    "atan" => a.atan2(b).to_degrees().rem_euclid(360.),
                    _ => a.powf(b),
                });
            }
        };
        self.push(Item::Flag(flag))
    }
}

fn execute(ops: &[Op], input: &[f64], output: &mut [f64]) -> Result<()> {
    let mut stack = Stack {
        items: [Item::Number(0.); MAX_STACK],
        len: 0,
    };
    for &value in input {
        stack.put(value)?;
    }
    let mut next = 0;
    while let Some(op) = ops.get(next) {
        next += 1;
        match *op {
            Op::Push(item) => stack.push(item)?,
            Op::Skip(count) => next += count,
            Op::Unless(count) => match stack.pop()? {
                Item::Flag(true) => {}
                Item::Flag(false) => next += count,
                Item::Number(_) => return Err(Error::Malformed),
            },
            Op::Call(name) => stack.call(name)?,
        }
    }
    for slot in output.iter_mut().rev() {
        *slot = stack.number()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffers::BufferPool;

    fn program(code: &str, input: &[f64], outputs: usize) -> Result<Vec<f64>> {
        let mut output = vec![0.; outputs];
        execute(&compile(code.as_bytes())?, input, &mut output)?;
        Ok(output)
    }

    #[test]
    fn calculator_operators_follow_postscript() {
        for (code, input, expected) in [
            ("{ 2 copy add 3 1 roll sub }", &[5., 3.][..], &[8., 2.][..]),
            (
                "{ dup 0.5 gt {1 exch sub} {2 mul} ifelse }",
                &[0.75],
                &[0.25],
            ),
            (
                "{ dup 0.5 gt {1 exch sub} {2 mul} ifelse }",
                &[0.25],
                &[0.5],
            ),
            ("{ 0 lt { 9 } if 4 }", &[-1.], &[9., 4.]),
            (
                "{ 7 2 idiv exch -7 3 mod 3 -1 roll }",
                &[1.],
                &[1., -1., 3.],
            ),
            ("{ 1 2 3 2 index }", &[], &[1., 2., 3., 1.]),
            (
                "{ 90 sin 0 cos add 0 1 atan 1 0 atan }",
                &[],
                &[2., 0., 90.],
            ),
            (
                "{ -4.5 round 4.5 truncate 12 10 and 1 3 bitshift }",
                &[],
                &[-4., 4., 8., 8.],
            ),
            (
                "{ true false or not { 1 } { 2 } ifelse % 註解\n }",
                &[],
                &[2.],
            ),
            (
                "{ 5 not 8 -2 bitshift 2 3 exp 100 log }",
                &[],
                &[-6., 2., 8., 2.],
            ),
        ] {
            let actual = program(code, input, expected.len()).expect(code);
            for (a, b) in actual.iter().zip(expected) {
                assert!((a - b).abs() < 1e-9, "{code}: {actual:?}");
            }
        }
    }

    #[test]
    fn calculator_rejects_overflow_underflow_and_bad_syntax() {
        let deep = ["{", "}"].map(|brace| brace.repeat(64)).concat();
        let long = format!("{{ {} }}", "1 pop ".repeat(MAX_OPS));
        let wide = format!("{{ {} }}", "1 ".repeat(MAX_STACK + 1));
        for (code, error) in [
            (deep.as_str(), Error::Limit),
            (&long, Error::Limit),
            (&wide, Error::Limit),
            ("{ pop pop }", Error::Malformed),
            ("{ 200 copy }", Error::Malformed),
            ("{ 1 5 1 roll }", Error::Malformed),
            ("{ 1 0 div }", Error::Malformed),
            ("{ -1 sqrt }", Error::Malformed),
            ("{ 1 { 2 } if }", Error::Malformed),
            ("{ true { 2 } }", Error::Malformed),
            ("{ 1 } { 2 }", Error::Malformed),
            ("{ 1", Error::Malformed),
            ("{ launch }", Error::Malformed),
        ] {
            assert_eq!(program(code, &[1.], 1), Err(error), "{code:.40}");
        }
    }

    #[test]
    fn sampled_grids_interpolate_and_stop_at_the_edges() {
        let pool = BufferPool::new(1024);
        let mut samples = ManagedVec::new(&pool);
        // 二乘二格點，各兩個 4 位元輸出。
        samples
            .extend_from_slice(&[0x0f, 0xf0, 0x00, 0xff])
            .expect("小型資料");
        let function = Function {
            domain: vec![[0., 1.]; 2],
            range: vec![[0., 1.], [0., 2.]],
            outputs: 2,
            cost: 1,
            body: Body::Sampled {
                size: vec![2, 2],
                encode: vec![[0., 1.]; 2],
                decode: vec![[0., 1.], [0., 2.]],
                bits: 4,
                samples,
            },
        };
        let mut output = [0.; 2];
        for (input, expected) in [
            ([0., 0.], [0., 2.]),
            ([1., 0.], [1., 0.]),
            ([2., 1.], [1., 2.]),
            ([0.5, 0.5], [0.5, 1.]),
        ] {
            function.eval(&input, &mut output).expect("有效輸入");
            for (a, b) in output.iter().zip(expected) {
                assert!((a - b).abs() < 1e-9, "{input:?}: {output:?}");
            }
        }
        assert!(function.eval(&[0.], &mut output).is_err());
    }

    #[test]
    fn stitching_selects_parts_and_includes_the_last_bound() {
        let ramp = |low: f64, high: f64| Function {
            domain: vec![[0., 1.]],
            range: Vec::new(),
            outputs: 1,
            cost: 1,
            body: Body::Power {
                low: vec![low],
                high: vec![high],
                exponent: 1.,
            },
        };
        let function = Function {
            domain: vec![[0., 1.]],
            range: Vec::new(),
            outputs: 1,
            cost: 1,
            body: Body::Stitched {
                parts: vec![ramp(0., 1.), ramp(5., 6.)],
                bounds: vec![0.5],
                encode: vec![[0., 1.], [1., 0.]],
            },
        };
        let mut output = [0.];
        for (input, expected) in [(0., 0.), (0.25, 0.5), (0.5, 6.), (1., 5.), (9., 5.)] {
            function.eval(&[input], &mut output).expect("有效輸入");
            assert!((output[0] - expected).abs() < 1e-9, "{input}");
        }
    }
}
