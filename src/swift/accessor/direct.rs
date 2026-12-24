//! Prove the runtime lookup and the value returned by each cache helper.
//! A specialized helper resolves the argument, not the entire property type.
use super::{AccessorType, CORE, Context, SYNC, add_imm, adrp, branch, ldr_imm, type_from_record};

const LOOKUP: &str = "_swift_getTypeByMangledNameInContextInMetadataState";

// Consume instructions in order. Branch offsets within a helper are part of
// its proof. Only references to external code or data vary with placement.
struct Cursor {
    pc: u64,
    bytes: Vec<u8>,
    at: usize,
}
impl Cursor {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let b = self.bytes.get(self.at..self.at + N)?.try_into().ok()?;
        self.at += N;
        Some(b)
    }
    fn expect(&mut self, bytes: &[u8]) -> Option<()> {
        if self.bytes.get(self.at..self.at + bytes.len())? != bytes {
            return None;
        }
        self.at += bytes.len();
        Some(())
    }
    fn rip(&mut self, op: &[u8]) -> Option<u64> {
        self.expect(op)?;
        let displacement = i32::from_le_bytes(self.take()?);
        self.pc
            .checked_add(self.at as u64)?
            .checked_add_signed(displacement.into())
    }
    fn words(&mut self, words: &[u32]) -> Option<()> {
        for word in words {
            self.expect(&word.to_le_bytes())?;
        }
        Some(())
    }
    fn pair(&mut self, dest: u32, base: u32, load: bool) -> Option<u64> {
        let pc = self.pc.checked_add(self.at as u64)?;
        let (r, page) = adrp(u32::from_le_bytes(self.take()?), pc)?;
        let word = u32::from_le_bytes(self.take()?);
        let (d, b, n) = if load {
            let (d, b, n, 8) = ldr_imm(word)? else {
                return None;
            };
            (d, b, n)
        } else {
            add_imm(word)?
        };
        if r != base || b != base || d != dest {
            return None;
        }
        page.checked_add(n)
    }
    fn bl(&mut self) -> Option<u64> {
        let pc = self.pc.checked_add(self.at as u64)?;
        let (addr, true) = branch(u32::from_le_bytes(self.take()?), pc)? else {
            return None;
        };
        Some(addr)
    }
}

impl Context<'_> {
    fn cursor(&self, pc: u64, n: usize, section: &str) -> Option<Cursor> {
        Some(Cursor {
            pc,
            at: 0,
            bytes: self.instructions(pc, n, section)?,
        })
    }

    fn body(&self, pc: u64, n: usize) -> Option<Cursor> {
        self.cursor(pc, n, "__text")
    }

    pub(super) fn stub_slot(&self, pc: u64) -> Option<u64> {
        // In addition to finding the slot, prove the stub preserves the
        // arguments. Only accept pointer-width loads into scratch registers.
        let slot = if !self.arm {
            self.cursor(pc, 6, "__stubs")?.rip(&[0xff, 0x25])?
        } else if self.meta.in_section(pc, "__auth_stubs") {
            let mut c = self.cursor(pc, 16, "__auth_stubs")?;
            let slot = c.pair(17, 17, false)?;
            c.words(&[0xf9400230, 0xd71f0a11])?; // ldr x16,[x17] / braa x16,x17
            slot
        } else {
            let mut c = self.cursor(pc, 12, "__stubs")?;
            let slot = c.pair(16, 16, true)?;
            c.words(&[0xd61f0200])?; // br x16
            slot
        };
        Some(slot)
    }

    fn stub(&self, pc: u64, expected: (&str, &str)) -> Option<()> {
        (self.import(self.stub_slot(pc)?)? == expected).then_some(())
    }

    // The shared path returns the lookup directly. Check both the cache-hit
    // return and the miss path passing (record + offset, length, null, null).
    pub(super) fn shared_helper(&self, pc: u64) -> Option<()> {
        let target = if self.arm {
            let mut c = self.body(pc, 80)?;
            c.words(&[
                0xa9be4ff4, 0xa9017bfd, 0x910043fd, 0xaa0003f3, 0xf9400000, 0x92400008, 0xf100001f,
                0xfa401900, 0x54000120, 0xf9400029, 0x9360fd28, 0x8b29c020, 0xaa0803e1, 0xd2800002,
                0xd2800003,
            ])?;
            let call = c.bl()?;
            c.words(&[0xf9000260, 0xa9417bfd, 0xa8c24ff4, 0xd65f03c0])?;
            call
        } else {
            let mut c = self.body(pc, 62)?;
            c.expect(b"\x48\x8b\x07\x48\x85\xc0\x0f\x94\xc1\x89\xc2\x08\xca\xf6\xc2\x01\x74\x2b")?;
            c.expect(
                b"\x55\x48\x89\xe5\x53\x50\x48\x89\xfb\x48\x8b\x06\x48\x63\xf8\x48\xc1\xf8\x20",
            )?;
            c.expect(b"\x48\x01\xf7\x48\x89\xc6\x31\xd2\x31\xc9")?;
            let call = c.rip(&[0xe8])?;
            c.expect(b"\x48\x89\x03\x48\x83\xc4\x08\x5b\x5d\xc3")?;
            call
        };
        self.stub(target, ("_swift_getTypeByMangledNameInContext2", CORE))
    }

    // Cache miss: sign-extend the relative typeref and its length, make the
    // metadata-state request, cache the tagged response, return it untagged.
    fn lookup(&self, pc: u64) -> Option<()> {
        let target = if self.arm {
            let mut c = self.body(pc, 84)?;
            c.words(&[
                0xf9400008, 0xb4000068, 0x927ff900, 0xd65f03c0, 0xa9be4ff4, 0xa9017bfd, 0x910043fd,
                0xaa0003f3, 0xf9400028, 0x9360fd02, 0x8b28c021, 0x52801fe0, 0xd2800003, 0xd2800004,
            ])?;
            let call = c.bl()?;
            c.words(&[
                0xb2400008, 0xf9000268, 0xa9417bfd, 0xa8c24ff4, 0x927ff900, 0xd65f03c0,
            ])?;
            call
        } else {
            let mut c = self.body(pc, 71)?;
            c.expect(b"\x48\x8b\x07\x48\x85\xc0\x74\x05\x48\x83\xe0\xfe\xc3\x55\x48\x89\xe5\x53\x50\x48\x89\xfb")?;
            c.expect(b"\x48\x8b\x16\x48\x63\xc2\x48\xc1\xfa\x20\x48\x01\xf0\xbf\xff\x00\x00\x00\x48\x89\xc6\x31\xc9\x45\x31\xc0")?;
            let call = c.rip(&[0xe8])?;
            c.expect(b"\x48\x83\xc8\x01\x48\x89\x03\x48\x83\xc4\x08\x5b\x5d\x48\x83\xe0\xfe\xc3")?;
            call
        };
        self.stub(target, (LOOKUP, CORE))
    }
    // The helper forwards cache2 and the record to lookup, then forwards
    // the original request and the returned argument to the constructor.
    fn record_helper(&self, pc: u64) -> Option<u64> {
        let (lookup, ctor) = if self.arm {
            let mut c = self.body(pc, 80)?;
            c.words(&[
                0xa9be4ff4, 0xa9017bfd, 0x910043fd, 0xaa0003f3, 0xf9400020, 0xb4000060, 0xd2800001,
                0x1400000a, 0xaa0103f4, 0xaa0203e0, 0xaa0303e1,
            ])?;
            let lookup = c.bl()?;
            c.words(&[0xaa0003e1, 0xaa1303e0])?;
            let ctor = c.bl()?;
            c.words(&[0xb5000041, 0xc89ffe80, 0xa9417bfd, 0xa8c24ff4, 0xd65f03c0])?;
            (lookup, ctor)
        } else {
            let mut c = self.body(pc, 61)?;
            c.expect(b"\x48\x8b\x06\x48\x85\xc0\x74\x03\x31\xd2\xc3\x55\x48\x89\xe5\x41\x56\x53")?;
            c.expect(b"\x49\x89\xf6\x48\x89\xfb\x48\x89\xd7\x48\x89\xce")?;
            let lookup = c.rip(&[0xe8])?;
            c.expect(b"\x48\x89\xdf\x48\x89\xc6")?;
            let ctor = c.rip(&[0xe8])?;
            c.expect(b"\x48\x85\xd2\x75\x05\x49\x89\x06\x31\xd2\x5b\x41\x5e\x5d\xc3")?;
            (lookup, ctor)
        };
        self.lookup(lookup)?;
        Some(ctor)
    }
    // The other helper loads its single generic argument from a bound metadata
    // pointer. The fast path and the successful store must use the same cache.
    fn imported_helper(&self, pc: u64, tuple: bool) -> Option<(u64, u64)> {
        // The empty tuple's metadata address point is one pointer past _$sytN,
        // just like the availability fallback. Prove this separately on the
        // constructor path. Ordinary standard types use the unadjusted import.
        let (load, slot, ctor, store) = if self.arm {
            let mut c = self.body(pc, if tuple { 84 } else { 80 })?;
            c.words(&[0xaa0003e8])?;
            let load = c.pair(0, 9, true)?;
            c.words(&[0xb4000060, 0xd2800001, 0xd65f03c0, 0xa9bf7bfd, 0x910003fd])?;
            let slot = if tuple {
                let slot = c.pair(9, 9, true)?;
                if add_imm(u32::from_le_bytes(c.take()?))? != (1, 9, 8) {
                    return None;
                }
                slot
            } else {
                c.pair(1, 1, true)?
            };
            c.words(&[0xaa0803e0])?;
            let ctor = c.bl()?;
            c.words(&[0xb4000061, 0xa8c17bfd, 0xd65f03c0])?;
            let store = c.pair(8, 8, false)?;
            c.words(&[0xc89ffd00, 0xa8c17bfd, 0xd65f03c0])?;
            (load, slot, ctor, store)
        } else {
            let mut c = self.body(pc, if tuple { 51 } else { 47 })?;
            let load = c.rip(&[0x48, 0x8b, 0x05])?;
            c.expect(b"\x48\x85\xc0\x74\x03\x31\xd2\xc3\x55\x48\x89\xe5")?;
            let slot = c.rip(&[0x48, 0x8b, 0x35])?;
            if tuple {
                c.expect(b"\x48\x83\xc6\x08")?; // add $8, %rsi
            }
            let ctor = c.rip(&[0xe8])?;
            c.expect(b"\x48\x85\xd2\x5d\x74\x01\xc3")?;
            let store = c.rip(&[0x48, 0x89, 0x05])?;
            c.expect(&[0xeb, if tuple { 0xd9 } else { 0xdd }])?;
            (load, slot, ctor, store)
        };
        self.cache(load)?;
        (load == store).then_some((slot, ctor))
    }
}

pub(super) fn resolve(ctx: &Context<'_>, pc: u64) -> Option<AccessorType> {
    let (guard, fallback, helper, record) = if ctx.arm {
        let mut c = ctx.body(pc, 52)?;
        let guard = c.pair(8, 8, true)?;
        // CBZ x8 skips the entire available path to the tuple fallback.
        let record = match u32::from_le_bytes(c.take()?) {
            0xb40000e8 => false,
            0xb40001a8 => {
                c.bytes = ctx.body(pc, 76)?.bytes;
                true
            }
            _ => return None,
        };
        c.words(&[0xa9bf7bfd, 0x910003fd])?;
        let args = if record {
            Some((
                c.pair(1, 1, false)?,
                c.pair(2, 2, false)?,
                c.pair(3, 3, false)?,
            ))
        } else {
            None
        };
        c.words(&[0xd2800000])?;
        let helper = c.bl()?;
        c.words(&[0xa8c17bfd, 0xd65f03c0])?;
        let fallback = c.pair(8, 8, true)?;
        c.words(&[0x91002100, 0xd65f03c0])?;
        (guard, fallback, helper, args)
    } else {
        let mut c = ctx.body(pc, 35)?;
        // RIP for cmp includes the final zero immediate.
        let guard = c.rip(&[0x48, 0x83, 0x3d])?.checked_add(1)?;
        c.expect(&[0, 0x74])?;
        let record = match c.take::<1>()? {
            [13] => false,
            [34] => {
                c.bytes = ctx.body(pc, 56)?.bytes;
                true
            }
            _ => return None,
        };
        c.expect(&[0x55, 0x48, 0x89, 0xe5])?;
        let args = if record {
            Some((
                c.rip(&[0x48, 0x8d, 0x35])?,
                c.rip(&[0x48, 0x8d, 0x15])?,
                c.rip(&[0x48, 0x8d, 0x0d])?,
            ))
        } else {
            None
        };
        c.expect(&[0x31, 0xff])?;
        let helper = c.rip(&[0xe8])?;
        c.expect(&[0x5d, 0xc3])?;
        let fallback = c.rip(&[0x48, 0x8b, 0x05])?;
        c.expect(&[0x48, 0x83, 0xc0, 8, 0xc3])?;
        (guard, fallback, helper, args)
    };
    ctx.availability(guard, fallback)?;
    if helper == pc {
        return None;
    }
    let (mut result, ctor) = if let Some((cache, secondary, record)) = record {
        if cache == secondary {
            return None;
        }
        ctx.cache(cache)?;
        ctx.cache(secondary)?;
        (
            type_from_record(ctx.meta, pc, record)?,
            ctx.record_helper(helper)?,
        )
    } else {
        let (tuple, (slot, ctor)) = [false, true]
            .into_iter()
            .find_map(|tuple| Some((tuple, ctx.imported_helper(helper, tuple)?)))?;
        let (name, CORE) = ctx.import(slot)? else {
            return None;
        };
        if tuple != (name == "_$sytN") {
            return None;
        }
        // Require a metadata symbol, not a descriptor or an accessor.
        let arg = name.strip_prefix("_$s")?.strip_suffix('N')?;
        if arg.is_empty()
            || arg.len() > 256
            || !arg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return None;
        }
        (
            AccessorType {
                function: pc,
                record: None,
                type_ref: slot,
                length: arg.len(),
                metadata_offset: tuple.then_some(8),
                constructor: None,
                helper: None,
                spelling: Some(arg.as_bytes().to_vec()),
            },
            ctor,
        )
    };
    ctx.stub(ctor, ("_$s15Synchronization5MutexVMa", SYNC))?;
    result.constructor = Some("Synchronization.Mutex");
    result.helper = Some(helper);
    Some(result)
}
