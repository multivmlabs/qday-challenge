//! KickMix operation stream plus the challenge's abstract table operations.

use serde::{Deserialize, Serialize};
use std::fmt::{Display, Formatter};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum OperationType {
    Neg = 0,
    Register = 1,
    AppendToRegister = 2,
    BitInvert = 3,
    BitStore0 = 4,
    BitStore1 = 5,
    X = 6,
    Z = 7,
    CX = 8,
    CZ = 9,
    Swap = 10,
    R = 11,
    Hmr = 12,
    CCX = 13,
    CCZ = 14,
    PushCondition = 15,
    PopCondition = 16,
    DebugPrint = 17,
    Lookup = 18,
    Unlookup = 19,
}

impl OperationType {
    pub const COUNT: usize = 20;

    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "NEG" => Self::Neg,
            "REGISTER" => Self::Register,
            "APPEND_TO_REGISTER" => Self::AppendToRegister,
            "BIT_INVERT" => Self::BitInvert,
            "BIT_STORE0" => Self::BitStore0,
            "BIT_STORE1" => Self::BitStore1,
            "X" => Self::X,
            "Z" => Self::Z,
            "CX" => Self::CX,
            "CZ" => Self::CZ,
            "SWAP" => Self::Swap,
            "R" => Self::R,
            "HMR" => Self::Hmr,
            "CCX" => Self::CCX,
            "CCZ" => Self::CCZ,
            "PUSH_CONDITION" => Self::PushCondition,
            "POP_CONDITION" => Self::PopCondition,
            "DEBUG_PRINT" => Self::DebugPrint,
            "LOOKUP" => Self::Lookup,
            "UNLOOKUP" => Self::Unlookup,
            _ => return None,
        })
    }

    pub fn from_u32(value: u32) -> Option<Self> {
        Self::from_name(match value {
            0 => "NEG",
            1 => "REGISTER",
            2 => "APPEND_TO_REGISTER",
            3 => "BIT_INVERT",
            4 => "BIT_STORE0",
            5 => "BIT_STORE1",
            6 => "X",
            7 => "Z",
            8 => "CX",
            9 => "CZ",
            10 => "SWAP",
            11 => "R",
            12 => "HMR",
            13 => "CCX",
            14 => "CCZ",
            15 => "PUSH_CONDITION",
            16 => "POP_CONDITION",
            17 => "DEBUG_PRINT",
            18 => "LOOKUP",
            19 => "UNLOOKUP",
            _ => return None,
        })
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Neg => "NEG",
            Self::Register => "REGISTER",
            Self::AppendToRegister => "APPEND_TO_REGISTER",
            Self::BitInvert => "BIT_INVERT",
            Self::BitStore0 => "BIT_STORE0",
            Self::BitStore1 => "BIT_STORE1",
            Self::X => "X",
            Self::Z => "Z",
            Self::CX => "CX",
            Self::CZ => "CZ",
            Self::Swap => "SWAP",
            Self::R => "R",
            Self::Hmr => "HMR",
            Self::CCX => "CCX",
            Self::CCZ => "CCZ",
            Self::PushCondition => "PUSH_CONDITION",
            Self::PopCondition => "POP_CONDITION",
            Self::DebugPrint => "DEBUG_PRINT",
            Self::Lookup => "LOOKUP",
            Self::Unlookup => "UNLOOKUP",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct QubitId(pub u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct BitId(pub u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RegisterId(pub u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TableId(pub u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct LeaseId(pub u64);

pub const NO_QUBIT: QubitId = QubitId(u64::MAX);
pub const NO_BIT: BitId = BitId(u64::MAX);
pub const NO_REG: RegisterId = RegisterId(u64::MAX);
pub const NO_TABLE: TableId = TableId(u64::MAX);
pub const NO_LEASE: LeaseId = LeaseId(u64::MAX);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum QubitOrBit {
    Qubit(QubitId),
    Bit(BitId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Op {
    pub kind: OperationType,
    pub q_control2: QubitId,
    pub q_control1: QubitId,
    pub q_target: QubitId,
    pub c_target: BitId,
    pub c_condition: BitId,
    pub r_target: RegisterId,
    pub r_target2: RegisterId,
    pub table: TableId,
    pub lease: LeaseId,
}

impl Op {
    pub const fn empty() -> Self {
        Self {
            kind: OperationType::Neg,
            q_control2: NO_QUBIT,
            q_control1: NO_QUBIT,
            q_target: NO_QUBIT,
            c_target: NO_BIT,
            c_condition: NO_BIT,
            r_target: NO_REG,
            r_target2: NO_REG,
            table: NO_TABLE,
            lease: NO_LEASE,
        }
    }

    pub fn validate_result(&self) -> Result<(), String> {
        for (left, right, label) in [
            (self.q_target, self.q_control1, "q_target==q_control1"),
            (self.q_target, self.q_control2, "q_target==q_control2"),
            (self.q_control1, self.q_control2, "q_control1==q_control2"),
        ] {
            if left != NO_QUBIT && left == right {
                return Err(format!("kind={:?} and {label}==q{}", self.kind, left.0));
            }
        }

        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Presence {
            Banned,
            Allowed,
            Required,
        }
        use Presence::{Allowed, Banned, Required};
        let mut q2 = Banned;
        let mut q1 = Banned;
        let mut qt = Banned;
        let mut bit = Banned;
        let mut cond = Banned;
        let mut r1 = Banned;
        let mut r2 = Banned;
        let mut table = Banned;
        let mut lease = Banned;

        match self.kind {
            OperationType::DebugPrint => {}
            OperationType::Register => r1 = Required,
            OperationType::AppendToRegister => {
                if (self.q_target == NO_QUBIT) == (self.c_target == NO_BIT) {
                    return Err("APPEND_TO_REGISTER needs exactly one qubit or bit".into());
                }
                qt = Allowed;
                bit = Allowed;
                r1 = Required;
            }
            OperationType::CCX | OperationType::CCZ => {
                q2 = Required;
                q1 = Required;
                qt = Required;
                cond = Allowed;
            }
            OperationType::CX | OperationType::CZ | OperationType::Swap => {
                q1 = Required;
                qt = Required;
                cond = Allowed;
            }
            OperationType::X | OperationType::Z | OperationType::R => {
                qt = Required;
                cond = Allowed;
            }
            OperationType::Neg => cond = Allowed,
            OperationType::Hmr => {
                qt = Required;
                bit = Required;
                cond = Allowed;
            }
            OperationType::BitInvert | OperationType::BitStore0 | OperationType::BitStore1 => {
                bit = Required;
                cond = Allowed;
            }
            OperationType::PushCondition => cond = Required,
            OperationType::PopCondition => {}
            OperationType::Lookup => {
                r1 = Required;
                r2 = Required;
                table = Required;
                lease = Required;
                cond = Allowed;
            }
            OperationType::Unlookup => {
                lease = Required;
                cond = Allowed;
            }
        }

        fn check<T: Copy + Eq + std::fmt::Debug>(
            actual: T,
            sentinel: T,
            rule: Presence,
            name: &str,
        ) -> Result<(), String> {
            if rule == Required && actual == sentinel {
                Err(format!("required operand {name} is absent"))
            } else if rule == Banned && actual != sentinel {
                Err(format!("banned operand {name} is present: {actual:?}"))
            } else {
                Ok(())
            }
        }

        check(self.q_control2, NO_QUBIT, q2, "q_control2")?;
        check(self.q_control1, NO_QUBIT, q1, "q_control1")?;
        check(self.q_target, NO_QUBIT, qt, "q_target")?;
        check(self.c_target, NO_BIT, bit, "c_target")?;
        check(self.c_condition, NO_BIT, cond, "c_condition")?;
        check(self.r_target, NO_REG, r1, "r_target")?;
        check(self.r_target2, NO_REG, r2, "r_target2")?;
        check(self.table, NO_TABLE, table, "table")?;
        check(self.lease, NO_LEASE, lease, "lease")?;
        Ok(())
    }

    pub fn validate(&self) {
        if let Err(error) = self.validate_result() {
            panic!("{error}");
        }
    }

    pub fn from_text(line: &str) -> Option<Self> {
        let words: Vec<&str> = line.split_whitespace().collect();
        if words.is_empty() || words[0].starts_with('#') {
            return None;
        }
        let mut out = Self::empty();
        out.kind = OperationType::from_name(words[0])
            .unwrap_or_else(|| panic!("unrecognized operation type '{}'", words[0]));
        let mut cursor = 1;

        let mut qubits = Vec::new();
        while cursor < words.len() && words[cursor].starts_with('q') {
            qubits.push(parse_id(words[cursor], 'q'));
            cursor += 1;
        }
        match qubits.as_slice() {
            [] => {}
            [target] => out.q_target = QubitId(*target),
            [control, target] => {
                out.q_control1 = QubitId(*control);
                out.q_target = QubitId(*target);
            }
            [control2, control1, target] => {
                out.q_control2 = QubitId(*control2);
                out.q_control1 = QubitId(*control1);
                out.q_target = QubitId(*target);
            }
            _ => panic!("too many qubit operands in '{line}'"),
        }

        if cursor < words.len() && words[cursor].starts_with('b') {
            out.c_target = BitId(parse_id(words[cursor], 'b'));
            cursor += 1;
        }
        if cursor < words.len() && words[cursor].starts_with('r') {
            out.r_target = RegisterId(parse_id(words[cursor], 'r'));
            cursor += 1;
        }
        if cursor < words.len() && words[cursor].starts_with('r') {
            out.r_target2 = RegisterId(parse_id(words[cursor], 'r'));
            cursor += 1;
        }
        if cursor < words.len() && words[cursor].starts_with('t') {
            out.table = TableId(parse_id(words[cursor], 't'));
            cursor += 1;
        }
        if cursor < words.len() && words[cursor].starts_with('l') {
            out.lease = LeaseId(parse_id(words[cursor], 'l'));
            cursor += 1;
        }
        if cursor + 1 < words.len() && words[cursor] == "if" {
            out.c_condition = BitId(parse_id(words[cursor + 1], 'b'));
            cursor += 2;
        }
        if cursor < words.len() && words[cursor].starts_with('#') {
            cursor = words.len();
        }
        assert_eq!(cursor, words.len(), "failed to parse line '{line}'");
        out.validate();
        Some(out)
    }
}

fn parse_id(token: &str, prefix: char) -> u64 {
    assert!(
        token.starts_with(prefix),
        "expected {prefix}<id>, got {token}"
    );
    let id = token[1..]
        .parse::<u64>()
        .expect("identifier must be an integer");
    assert_ne!(id, u64::MAX, "sentinel identifier is not serializable");
    id
}

impl Display for Op {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.kind.name())?;
        for id in [self.q_control2, self.q_control1, self.q_target] {
            if id != NO_QUBIT {
                write!(formatter, " q{}", id.0)?;
            }
        }
        if self.c_target != NO_BIT {
            write!(formatter, " b{}", self.c_target.0)?;
        }
        if self.r_target != NO_REG {
            write!(formatter, " r{}", self.r_target.0)?;
        }
        if self.r_target2 != NO_REG {
            write!(formatter, " r{}", self.r_target2.0)?;
        }
        if self.table != NO_TABLE {
            write!(formatter, " t{}", self.table.0)?;
        }
        if self.lease != NO_LEASE {
            write!(formatter, " l{}", self.lease.0)?;
        }
        if self.c_condition != NO_BIT {
            write!(formatter, " if b{}", self.c_condition.0)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Circuit {
    pub num_qubits: u64,
    pub num_bits: u64,
    pub num_registers: u64,
    pub operations: Vec<Op>,
    pub registers: Vec<Vec<QubitOrBit>>,
}

impl Circuit {
    pub fn from_text(text: &str) -> Self {
        Self::from_operations(text.lines().filter_map(Op::from_text).collect())
    }

    pub fn from_kmx<P: AsRef<Path>>(path: P) -> std::io::Result<Self> {
        let reader = BufReader::new(File::open(path)?);
        let mut operations = Vec::new();
        for line in reader.lines() {
            if let Some(op) = Op::from_text(&line?) {
                operations.push(op);
            }
        }
        Ok(Self::from_operations(operations))
    }

    pub fn from_operations(operations: Vec<Op>) -> Self {
        let (num_qubits, num_bits, num_registers, registers) = analyze_ops(operations.iter());
        Self {
            num_qubits,
            num_bits,
            num_registers,
            operations,
            registers,
        }
    }

    pub fn to_text(&self) -> String {
        self.operations.iter().map(|op| format!("{op}\n")).collect()
    }
}

pub fn analyze_ops<'a>(ops: impl Iterator<Item = &'a Op>) -> (u64, u64, u64, Vec<Vec<QubitOrBit>>) {
    let mut registers: Vec<Vec<QubitOrBit>> = Vec::new();
    let mut num_qubits = 0;
    let mut num_bits = 0;
    let mut num_registers = 0;
    for op in ops {
        for q in [op.q_control2, op.q_control1, op.q_target] {
            if q != NO_QUBIT {
                num_qubits = num_qubits.max(q.0 + 1);
            }
        }
        for bit in [op.c_target, op.c_condition] {
            if bit != NO_BIT {
                num_bits = num_bits.max(bit.0 + 1);
            }
        }
        for register in [op.r_target, op.r_target2] {
            if register != NO_REG {
                num_registers = num_registers.max(register.0 + 1);
                registers.resize_with(num_registers as usize, Vec::new);
            }
        }
        if op.kind == OperationType::AppendToRegister {
            let register = &mut registers[op.r_target.0 as usize];
            if op.q_target != NO_QUBIT {
                register.push(QubitOrBit::Qubit(op.q_target));
            }
            if op.c_target != NO_BIT {
                register.push(QubitOrBit::Bit(op.c_target));
            }
        }
    }
    (num_qubits, num_bits, num_registers, registers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_text_round_trip() {
        let op = Op::from_text("LOOKUP r0 r3 t2 l9 if b4").unwrap();
        assert_eq!(op.kind, OperationType::Lookup);
        assert_eq!(op.r_target, RegisterId(0));
        assert_eq!(op.r_target2, RegisterId(3));
        assert_eq!(op.table, TableId(2));
        assert_eq!(op.lease, LeaseId(9));
        assert_eq!(op.to_string(), "LOOKUP r0 r3 t2 l9 if b4");
        assert_eq!(Op::from_text(&op.to_string()), Some(op));
    }

    #[test]
    fn old_gate_text_is_unchanged() {
        let op = Op::from_text("CCX q1 q2 q3 if b5").unwrap();
        assert_eq!(op.to_string(), "CCX q1 q2 q3 if b5");
    }

    #[test]
    fn unlookup_rejects_extra_operands() {
        let mut op = Op::empty();
        op.kind = OperationType::Unlookup;
        op.lease = LeaseId(1);
        op.table = TableId(2);
        assert!(op.validate_result().is_err());
    }
}
