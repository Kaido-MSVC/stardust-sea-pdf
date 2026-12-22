//! 有效物件定位、間接長度及物件串流。

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use super::object::{
    Dict, Meter, ObjectRef, Parser, Value, cancelled, push, required, stream_bytes,
};
use super::xref::{Entry, MAX_ENTRIES, Xref};
use crate::buffers::{BufferPool, BufferUsage, ManagedVec};
use crate::filters::Decoded;
use crate::{Budget, Error, Limits, Result, filters};

const MAX_CACHED_STREAM_BYTES: usize = 64 << 20;

#[derive(Debug, Clone)]
pub(crate) struct Object<'a> {
    pub(crate) id: ObjectRef,
    pub(crate) value: Rc<Value>,
    raw: Option<&'a [u8]>,
}

impl<'a> Object<'a> {
    pub(crate) fn bytes(&self) -> Result<&'a [u8]> {
        self.raw.ok_or(Error::Malformed)
    }

    pub(crate) fn has_stream(&self) -> bool {
        self.raw.is_some()
    }
}

#[derive(Debug)]
struct ObjectStream<'a> {
    bytes: Decoded<'a>,
    slots: ManagedVec<(u32, usize)>,
}

#[derive(Debug)]
pub(crate) struct Resolver<'a> {
    input: &'a [u8],
    xref: Xref,
    meter: Meter<'a>,
    budget: Budget,
    pool: Rc<BufferPool>,
    active: Vec<ObjectRef>,
    decoding: Vec<u32>,
    objects: HashMap<ObjectRef, Object<'a>>,
    streams: HashMap<u32, ObjectStream<'a>>,
    cached_bytes: usize,
    slots_left: usize,
    depth: usize,
}

impl<'a> Resolver<'a> {
    pub(crate) fn new(
        input: &'a [u8],
        start: usize,
        mut limits: Limits,
        cancel: &'a AtomicBool,
    ) -> Result<Self> {
        let depth = limits.ref_depth.min(64);
        limits.stream = limits.stream.min(64 << 20);
        limits.expanded = limits.expanded.min(512 << 20);
        let mut meter = Meter::new(cancel, depth);
        let mut budget = Budget::new(limits);
        let pool = BufferPool::new(limits.buffers);
        let xref = Xref::read(input, start, &mut meter, &mut budget, &pool)?;
        Ok(Self {
            input,
            xref,
            meter: meter.retaining(&pool),
            budget,
            pool,
            active: Vec::new(),
            decoding: Vec::new(),
            objects: HashMap::new(),
            streams: HashMap::new(),
            cached_bytes: 0,
            slots_left: MAX_ENTRIES,
            depth,
        })
    }

    pub(crate) fn root(&self) -> ObjectRef {
        self.xref.root
    }

    pub(crate) fn resolve(&mut self, id: ObjectRef) -> Result<Object<'a>> {
        cancelled(self.meter.cancel)?;
        if let Some(object) = self.objects.get(&id) {
            return Ok(object.clone());
        }
        if self.active.contains(&id) {
            return Err(Error::Malformed);
        }
        if self.active.len() >= self.depth {
            return Err(Error::Limit);
        }
        push(&mut self.active, id)?;
        let object = self.load(id);
        self.active.pop();
        let object = object?;
        self.objects.try_reserve(1).map_err(|_| Error::Limit)?;
        self.objects.insert(id, object.clone());
        Ok(object)
    }

    fn load(&mut self, id: ObjectRef) -> Result<Object<'a>> {
        match self.xref.entries.get(&id.number).copied() {
            Some(Entry::Direct { offset, generation }) if generation == id.generation => {
                self.direct(id, offset)
            }
            Some(Entry::Compressed { stream, index }) if id.generation == 0 => {
                self.compressed(id.number, stream, index)
            }
            _ => Err(Error::Malformed),
        }
    }

    fn direct(&mut self, id: ObjectRef, offset: usize) -> Result<Object<'a>> {
        let (actual, value, start) = Parser::new(self.input, offset, &mut self.meter).indirect()?;
        if id != actual {
            return Err(Error::Malformed);
        }
        let raw = start
            .map(|start| {
                let length = required(value.dict()?, b"Length")?;
                let resolved = self.direct_value(length)?;
                let length = resolved.as_deref().unwrap_or(length).unsigned()?;
                stream_bytes(self.input, start, length, &mut self.meter)
            })
            .transpose()?;
        Ok(Object {
            id,
            value: Rc::new(value),
            raw,
        })
    }

    fn compressed(&mut self, number: u32, stream: u32, index: usize) -> Result<Object<'a>> {
        if !self.streams.contains_key(&stream) {
            if self.decoding.contains(&stream) {
                return Err(Error::Malformed);
            }
            push(&mut self.decoding, stream)?;
            let parsed = self.load_stream(stream);
            self.decoding.pop();
            parsed?;
        }
        let container = self.streams.get(&stream).ok_or(Error::Malformed)?;
        let &(actual, start) = container.slots.get(index).ok_or(Error::Malformed)?;
        if actual != number {
            return Err(Error::Malformed);
        }
        let end = container
            .slots
            .get(index + 1)
            .map_or(container.bytes.len(), |slot| slot.1);
        let mut parser = Parser::new(&container.bytes[start..end], 0, &mut self.meter);
        let value = parser.value()?;
        parser.finish()?;
        Ok(Object {
            id: ObjectRef {
                number,
                generation: 0,
            },
            value: Rc::new(value),
            raw: None,
        })
    }

    fn load_stream(&mut self, number: u32) -> Result<()> {
        if !matches!(
            self.xref.entries.get(&number),
            Some(Entry::Direct { generation: 0, .. })
        ) {
            return Err(Error::Malformed);
        }
        let object = self.resolve(ObjectRef {
            number,
            generation: 0,
        })?;
        let dict = object.value.dict()?;
        if required(dict, b"Type")?.name()? != b"ObjStm" {
            return Err(Error::Malformed);
        }
        let count = self.unsigned_field(dict, b"N")?;
        let first = self.unsigned_field(dict, b"First")?;
        self.slots_left = self.slots_left.checked_sub(count).ok_or(Error::Limit)?;
        let bytes = self.decode(&object)?;
        let cached = self
            .cached_bytes
            .checked_add(bytes.charged())
            .ok_or(Error::Limit)?;
        if cached > MAX_CACHED_STREAM_BYTES {
            return Err(Error::Limit);
        }
        let slots = object_slots(&bytes, count, first, &mut self.meter, &self.pool)?;
        self.streams.try_reserve(1).map_err(|_| Error::Limit)?;
        self.streams.insert(number, ObjectStream { bytes, slots });
        self.cached_bytes = cached;
        Ok(())
    }

    fn unsigned_field(&mut self, dict: &Dict, key: &[u8]) -> Result<usize> {
        let value = required(dict, key)?;
        self.direct_value(value)?
            .as_deref()
            .unwrap_or(value)
            .unsigned()
    }

    pub(crate) fn dereference(&mut self, mut id: ObjectRef) -> Result<Object<'a>> {
        let mut seen = Vec::new();
        loop {
            if seen.contains(&id) {
                return Err(Error::Malformed);
            }
            if self.active.len() + seen.len() >= self.depth {
                return Err(Error::Limit);
            }
            let object = self.resolve(id)?;
            if let Value::Ref(next) = *object.value {
                push(&mut seen, id)?;
                id = next;
            } else {
                return Ok(object);
            }
        }
    }

    pub(crate) fn direct_value(&mut self, value: &Value) -> Result<Option<Rc<Value>>> {
        let Value::Ref(id) = value else {
            return Ok(None);
        };
        let object = self.dereference(*id)?;
        if object.has_stream() {
            return Err(Error::Malformed);
        }
        Ok(Some(object.value))
    }

    pub(crate) fn decode(&mut self, object: &Object<'a>) -> Result<Decoded<'a>> {
        let raw = object.raw.ok_or(Error::Malformed)?;
        let pipeline = filters::pipeline(object.value.dict()?, |value| self.direct_value(value))?;
        filters::decode(
            raw,
            &pipeline,
            &mut self.budget,
            &self.pool,
            self.meter.cancel,
        )
    }

    pub(crate) fn decode_samples(
        &mut self,
        object: &Object<'a>,
        expected: usize,
        rows: usize,
    ) -> Result<Decoded<'a>> {
        let raw = object.raw.ok_or(Error::Malformed)?;
        let pipeline = filters::pipeline(object.value.dict()?, |value| self.direct_value(value))?;
        filters::decode_bounded(
            raw,
            &pipeline,
            &mut self.budget,
            &self.pool,
            self.meter.cancel,
            Some((expected, rows)),
        )
    }

    pub(crate) fn decode_inline_image<'s>(
        &mut self,
        dict: &Dict,
        bytes: &'s [u8],
        expected: usize,
        rows: usize,
    ) -> Result<(Decoded<'s>, usize)> {
        let pipeline = filters::pipeline(dict, |value| self.direct_value(value))?;
        filters::decode_inline(
            bytes,
            &pipeline,
            expected,
            rows,
            &mut self.budget,
            &self.pool,
            self.meter.cancel,
        )
    }

    pub(crate) fn stream_limit(&self) -> usize {
        self.budget.limits.stream
    }

    pub(crate) fn charge_image(&mut self, encoded: usize, pixels: usize) -> Result<()> {
        self.budget.charge_encoded(encoded, self.meter.cancel)?;
        self.budget.charge(&mut 0, pixels, self.meter.cancel)
    }

    pub(crate) fn buffer_usage(&self) -> BufferUsage {
        self.pool.usage()
    }

    pub(crate) fn pool(&self) -> Rc<BufferPool> {
        Rc::clone(&self.pool)
    }

    pub(crate) fn cancel_flag(&self) -> &'a AtomicBool {
        self.meter.cancel
    }

    pub(crate) fn check_cancel(&self) -> Result<()> {
        cancelled(self.meter.cancel)
    }

    pub(crate) fn offset(&self, id: ObjectRef) -> Option<usize> {
        let entry = self.xref.entries.get(&id.number)?;
        match entry {
            Entry::Direct { offset, .. } => Some(*offset),
            Entry::Compressed { stream, .. } => match self.xref.entries.get(stream)? {
                Entry::Direct { offset, .. } => Some(*offset),
                _ => None,
            },
            Entry::Absent => None,
        }
    }
}

fn object_slots(
    data: &[u8],
    count: usize,
    first: usize,
    meter: &mut Meter<'_>,
    pool: &Rc<BufferPool>,
) -> Result<ManagedVec<(u32, usize)>> {
    let header = data.get(..first).ok_or(Error::Malformed)?;
    let mut parser = Parser::new(header, 0, meter);
    let mut slots = ManagedVec::new(pool);
    let mut ids = HashSet::new();
    for _ in 0..count {
        let id = u32::try_from(parser.unsigned()?).map_err(|_| Error::Malformed)?;
        let start = first
            .checked_add(parser.unsigned()?)
            .ok_or(Error::Malformed)?;
        if id == 0
            || (slots.is_empty() && start != first)
            || start >= data.len()
            || slots.last().is_some_and(|(_, previous)| start <= *previous)
        {
            return Err(Error::Malformed);
        }
        ids.try_reserve(1).map_err(|_| Error::Limit)?;
        if !ids.insert(id) {
            return Err(Error::Malformed);
        }
        slots.push((id, start))?;
    }
    parser.finish()?;
    Ok(slots)
}
