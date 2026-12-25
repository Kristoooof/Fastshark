//! Reads instructions, one after the other.

use super::read::Reader;
use super::types::ValType;
use super::{Checked, Wrong};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockType {
    Empty,
    Value(ValType),
    /// The number of a type of functions.
    Of(u32),
}

/// Where in a memory.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    pub memory: u32,
    pub offset: u64,
    pub align: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Catch {
    /// `None` catches everything.
    pub tag: Option<u32>,
    /// The exception itself is wanted as well.
    pub whole: bool,
    pub label: u32,
}

#[derive(Clone, Debug)]
pub enum Op {
    Unreachable,
    Nop,
    Block(BlockType),
    Loop(BlockType),
    If(BlockType),
    Else,
    End,
    Try(BlockType),
    Catch(u32),
    CatchAll,
    Rethrow(u32),
    Delegate(u32),
    Throw(u32),
    ThrowRef,
    TryTable(BlockType, Vec<Catch>),
    Br(u32),
    BrIf(u32),
    BrTable(Vec<u32>, u32),
    BrOnNull(u32),
    BrOnNonNull(u32),
    Return,
    Call(u32),
    CallIndirect {
        of: u32,
        table: u32,
    },
    ReturnCall(u32),
    ReturnCallIndirect {
        of: u32,
        table: u32,
    },
    Drop,
    Select(Option<ValType>),
    LocalGet(u32),
    LocalSet(u32),
    LocalTee(u32),
    GlobalGet(u32),
    GlobalSet(u32),
    TableGet(u32),
    TableSet(u32),
    /// The number of the instruction, see [`access`].
    Load(u32, Place),
    Store(u32, Place),
    MemorySize(u32),
    MemoryGrow(u32),
    I32Const(i32),
    I64Const(i64),
    F32Const(u32),
    F64Const(u64),
    V128Const([u8; 16]),
    RefNull(ValType),
    RefIsNull,
    RefAsNonNull,
    RefFunc(u32),
    MemoryInit {
        data: u32,
        memory: u32,
    },
    DataDrop(u32),
    MemoryCopy {
        to: u32,
        from: u32,
    },
    MemoryFill(u32),
    TableInit {
        elem: u32,
        table: u32,
    },
    ElemDrop(u32),
    TableCopy {
        to: u32,
        from: u32,
    },
    TableGrow(u32),
    TableSize(u32),
    TableFill(u32),
    /// Only takes values and gives some, see [`signature`].
    Plain(u32),
    Shuffle([u8; 16]),
    Lane(u32, u8),
    LoadLane(u32, Place, u8),
    StoreLane(u32, Place, u8),
}

/// Added to the numbers of instructions after a prefix.
pub const FC: u32 = 0xFC00;
pub const FD: u32 = 0xF_D000;

pub fn next(r: &mut Reader) -> Checked<Op> {
    let at = r.at();
    let bad = |what: String| Err(Wrong { what, at });
    Ok(match r.byte()? {
        0x00 => Op::Unreachable,
        0x01 => Op::Nop,
        0x02 => Op::Block(r.block_type()?),
        0x03 => Op::Loop(r.block_type()?),
        0x04 => Op::If(r.block_type()?),
        0x05 => Op::Else,
        0x06 => Op::Try(r.block_type()?),
        0x07 => Op::Catch(r.u32()?),
        0x08 => Op::Throw(r.u32()?),
        0x09 => Op::Rethrow(r.u32()?),
        0x0A => Op::ThrowRef,
        0x0B => Op::End,
        0x0C => Op::Br(r.u32()?),
        0x0D => Op::BrIf(r.u32()?),
        0x0E => {
            let n = r.count(65520, "br_table")?;
            let all = (0..n).map(|_| r.u32()).collect::<Checked<Vec<u32>>>()?;
            Op::BrTable(all, r.u32()?)
        }
        0x0F => Op::Return,
        0x10 => Op::Call(r.u32()?),
        0x11 => Op::CallIndirect { of: r.u32()?, table: r.u32()? },
        0x12 => Op::ReturnCall(r.u32()?),
        0x13 => Op::ReturnCallIndirect { of: r.u32()?, table: r.u32()? },
        0x18 => Op::Delegate(r.u32()?),
        0x19 => Op::CatchAll,
        0x1A => Op::Drop,
        0x1B => Op::Select(None),
        0x1C => {
            if r.u32()? != 1 {
                return bad("invalid result arity".into());
            }
            Op::Select(Some(r.val_type()?))
        }
        0x1F => {
            let of = r.block_type()?;
            let mut all = Vec::new();
            for _ in 0..r.count(10_000, "catch")? {
                let kind = r.byte()?;
                if kind > 3 {
                    return bad("malformed catch clause".into());
                }
                let tag = if kind < 2 { Some(r.u32()?) } else { None };
                all.push(Catch { tag, whole: kind & 1 == 1, label: r.u32()? });
            }
            Op::TryTable(of, all)
        }
        0x20 => Op::LocalGet(r.u32()?),
        0x21 => Op::LocalSet(r.u32()?),
        0x22 => Op::LocalTee(r.u32()?),
        0x23 => Op::GlobalGet(r.u32()?),
        0x24 => Op::GlobalSet(r.u32()?),
        0x25 => Op::TableGet(r.u32()?),
        0x26 => Op::TableSet(r.u32()?),
        b @ 0x28..=0x35 => Op::Load(b.into(), r.place()?),
        b @ 0x36..=0x3E => Op::Store(b.into(), r.place()?),
        0x3F => Op::MemorySize(r.u32()?),
        0x40 => Op::MemoryGrow(r.u32()?),
        0x41 => Op::I32Const(r.s32()?),
        0x42 => Op::I64Const(r.s64()?),
        0x43 => Op::F32Const(u32::from_le_bytes(r.array()?)),
        0x44 => Op::F64Const(u64::from_le_bytes(r.array()?)),
        b @ 0x45..=0xC4 => Op::Plain(b.into()),
        0xD0 => Op::RefNull(r.heap_type()?),
        0xD1 => Op::RefIsNull,
        0xD2 => Op::RefFunc(r.u32()?),
        0xD4 => Op::RefAsNonNull,
        0xD5 => Op::BrOnNull(r.u32()?),
        0xD6 => Op::BrOnNonNull(r.u32()?),
        0xFC => match r.u32()? {
            n @ 0..=7 => Op::Plain(FC + n),
            8 => Op::MemoryInit { data: r.u32()?, memory: r.u32()? },
            9 => Op::DataDrop(r.u32()?),
            10 => Op::MemoryCopy { to: r.u32()?, from: r.u32()? },
            11 => Op::MemoryFill(r.u32()?),
            12 => Op::TableInit { elem: r.u32()?, table: r.u32()? },
            13 => Op::ElemDrop(r.u32()?),
            14 => Op::TableCopy { to: r.u32()?, from: r.u32()? },
            15 => Op::TableGrow(r.u32()?),
            16 => Op::TableSize(r.u32()?),
            17 => Op::TableFill(r.u32()?),
            n => return bad(format!("invalid numeric opcode 0xfc{n:02x}")),
        },
        0xFD => match r.u32()? {
            n @ (0..=10 | 92 | 93) => Op::Load(FD + n, r.place()?),
            11 => Op::Store(FD + 11, r.place()?),
            12 => Op::V128Const(r.array()?),
            13 => Op::Shuffle(r.array()?),
            n @ 21..=34 => Op::Lane(FD + n, r.byte()?),
            n @ 84..=87 => Op::LoadLane(FD + n, r.place()?, r.byte()?),
            n @ 88..=91 => Op::StoreLane(FD + n, r.place()?, r.byte()?),
            n if signature(FD.saturating_add(n)).is_some() => Op::Plain(FD + n),
            n => return bad(format!("invalid SIMD opcode 0xfd{n:02x}")),
        },
        b => return bad(format!("invalid opcode 0x{b:02x}")),
    })
}

/// What a load or store does: its type, and how many bytes it touches.
pub fn access(code: u32) -> (ValType, u32) {
    use ValType::*;
    match code {
        0x28 | 0x36 => (I32, 4),
        0x29 | 0x37 => (I64, 8),
        0x2A | 0x38 => (F32, 4),
        0x2B | 0x39 => (F64, 8),
        0x2C | 0x2D | 0x3A => (I32, 1),
        0x2E | 0x2F | 0x3B => (I32, 2),
        0x30 | 0x31 | 0x3C => (I64, 1),
        0x32 | 0x33 | 0x3D => (I64, 2),
        0x34 | 0x35 | 0x3E => (I64, 4),
        _ => (
            V128,
            match code - FD {
                1..=6 | 10 | 87 | 91 | 93 => 8,
                7 | 84 | 88 => 1,
                8 | 85 | 89 => 2,
                9 | 86 | 90 | 92 => 4,
                _ => 16,
            },
        ),
    }
}

/// How many lanes there are for an instruction with a lane.
pub fn lanes(code: u32) -> u8 {
    match code - FD {
        21..=23 | 84 | 88 => 16,
        24..=26 | 85 | 89 => 8,
        27 | 28 | 31 | 32 | 86 | 90 => 4,
        _ => 2,
    }
}

/// What a plain instruction takes and gives, a letter for each: `i`, `l`,
/// `f`, `d` for numbers, `v` for vectors.
pub fn signature(code: u32) -> Option<(&'static str, char)> {
    Some(match code {
        0x45 => ("i", 'i'),
        0x46..=0x4F | 0x6A..=0x78 => ("ii", 'i'),
        0x50 => ("l", 'i'),
        0x51..=0x5A => ("ll", 'i'),
        0x5B..=0x60 => ("ff", 'i'),
        0x61..=0x66 => ("dd", 'i'),
        0x67..=0x69 | 0xC0 | 0xC1 => ("i", 'i'),
        0x79..=0x7B | 0xC2..=0xC4 => ("l", 'l'),
        0x7C..=0x8A => ("ll", 'l'),
        0x8B..=0x91 => ("f", 'f'),
        0x92..=0x98 => ("ff", 'f'),
        0x99..=0x9F => ("d", 'd'),
        0xA0..=0xA6 => ("dd", 'd'),
        0xA7 => ("l", 'i'),
        0xA8 | 0xA9 | 0xBC => ("f", 'i'),
        0xAA | 0xAB => ("d", 'i'),
        0xAC | 0xAD => ("i", 'l'),
        0xAE | 0xAF => ("f", 'l'),
        0xB0 | 0xB1 | 0xBD => ("d", 'l'),
        0xB2 | 0xB3 | 0xBE => ("i", 'f'),
        0xB4 | 0xB5 => ("l", 'f'),
        0xB6 => ("d", 'f'),
        0xB7 | 0xB8 => ("i", 'd'),
        0xB9 | 0xBA | 0xBF => ("l", 'd'),
        0xBB => ("f", 'd'),
        0xFC00 | 0xFC01 => ("f", 'i'),
        0xFC02 | 0xFC03 => ("d", 'i'),
        0xFC04 | 0xFC05 => ("f", 'l'),
        0xFC06 | 0xFC07 => ("d", 'l'),
        FD.. => match code - FD {
            14 | 35..=76 | 78..=81 | 0x100 => ("vv", 'v'),
            15..=17 => ("i", 'v'),
            18 => ("l", 'v'),
            19 => ("f", 'v'),
            20 => ("d", 'v'),
            77 | 94..=98 | 103..=106 | 116 | 117 | 122 | 124..=129 | 135..=138 | 148 => ("v", 'v'),
            82 | 0x105..=0x10C | 0x113 => ("vvv", 'v'),
            83 | 99 | 100 | 131 | 132 | 163 | 164 | 195 | 196 => ("v", 'i'),
            107..=109 | 139..=141 | 171..=173 | 203..=205 => ("vi", 'v'),
            101 | 102 | 110..=115 | 118..=121 | 123 | 130 | 133 | 134 | 142..=147 | 149..=153 | 155..=159 => {
                ("vv", 'v')
            }
            174 | 177 | 181..=186 | 188..=191 | 206 | 209 | 213..=223 | 228..=235 | 240..=247 => ("vv", 'v'),
            160 | 161 | 167..=170 | 192 | 193 | 199..=202 | 224 | 225 | 227 | 236 | 237 | 239 | 248..=255 => ("v", 'v'),
            0x101..=0x104 => ("v", 'v'),
            0x10D..=0x112 => ("vv", 'v'),
            _ => return None,
        },
        _ => return None,
    })
}

pub fn letter(c: char) -> ValType {
    match c {
        'i' => ValType::I32,
        'l' => ValType::I64,
        'f' => ValType::F32,
        'd' => ValType::F64,
        _ => ValType::V128,
    }
}
