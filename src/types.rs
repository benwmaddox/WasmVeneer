//! What a module's type section says, by index: function signatures, struct
//! and array layouts, supertypes and rec groups. Instruction signatures and
//! subtype checks read it.
//!
//! Source code names a declared type (`ref Point`); the binary uses its index.
//! `names` and `index` turn one into the other.

use crate::ast::{Heap, RefTy, Ty, Val};
use std::collections::HashMap;
use wasmparser::{HeapType, UnpackedIndex};

/// A struct field or array element, by wasm type.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StorageVal {
    I8,
    I16,
    Val(Val),
}

impl StorageVal {
    /// What reading it gives: packed fields read as i32.
    pub fn unpacked(self) -> Val {
        match self {
            StorageVal::I8 | StorageVal::I16 => Val::I32,
            StorageVal::Val(v) => v,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FieldVal {
    pub mutable: bool,
    pub st: StorageVal,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CompVal {
    Func(Vec<Val>, Vec<Val>),
    Struct(Vec<FieldVal>),
    Array(FieldVal),
}

/// One entry of the type section.
#[derive(Clone, Debug, PartialEq)]
pub struct TypeInfo {
    pub comp: CompVal,
    pub sup: Option<u32>,
    /// Final: no type may name this one as its supertype. Wasm's default.
    pub fin: bool,
    /// Set when the type is in an explicit `rec` group: the group's first index and length.
    pub rec: Option<(u32, u32)>,
}

impl TypeInfo {
    /// A function type the compiler would write by itself: final, no
    /// supertype, alone in its group.
    pub fn plain_func(&self) -> Option<(&[Val], &[Val])> {
        match &self.comp {
            CompVal::Func(p, r) if self.fin && self.sup.is_none() && self.rec.is_none() => {
                Some((p, r))
            }
            _ => None,
        }
    }

    pub fn is_plain_func(&self) -> bool {
        self.plain_func().is_some()
    }

    /// The abstract heap every reference to this type also belongs to.
    pub fn kind(&self) -> Heap {
        match self.comp {
            CompVal::Func(..) => Heap::Func,
            CompVal::Struct(_) => Heap::Struct,
            CompVal::Array(_) => Heap::Array,
        }
    }
}

/// What the module says about its items, for instructions whose types depend on it.
#[derive(Default, Clone)]
pub struct ModTypes {
    pub defs: Vec<TypeInfo>,
    /// Each type's name, by index.
    pub names: Vec<&'static str>,
    pub index: HashMap<&'static str, u32>,
    /// Each struct type's field names, by type index (empty for other types).
    pub fields: Vec<Vec<&'static str>>,
    /// Types with the same canonical id are the same type to wasm
    /// (equal definitions in equal rec groups).
    pub canon: Vec<u32>,
    /// Each function's type index, imports first.
    pub funcs: Vec<u32>,
    /// Each exception tag's type index, imports first.
    pub tags: Vec<u32>,
    /// Each table's element type, imports first.
    pub tables: Vec<RefTy>,
    /// Which memories and tables use 64-bit addresses, imports first.
    pub mem64: Vec<bool>,
    pub table64: Vec<bool>,
}

impl ModTypes {
    /// Sets the types, named by `names`, and works out which are the same.
    pub fn set_types(&mut self, defs: Vec<TypeInfo>, names: Vec<&'static str>) {
        self.index = names
            .iter()
            .enumerate()
            .map(|(k, n)| (*n, k as u32))
            .collect();
        self.defs = defs;
        self.names = names;
        self.canonicalize();
    }

    pub fn func(&self, t: u32) -> Option<(&[Val], &[Val])> {
        match &self.defs.get(t as usize)?.comp {
            CompVal::Func(p, r) => Some((p, r)),
            _ => None,
        }
    }

    pub fn struct_fields(&self, t: u32) -> Option<&[FieldVal]> {
        match &self.defs.get(t as usize)?.comp {
            CompVal::Struct(f) => Some(f),
            _ => None,
        }
    }

    pub fn array_elem(&self, t: u32) -> Option<FieldVal> {
        match &self.defs.get(t as usize)?.comp {
            CompVal::Array(f) => Some(*f),
            _ => None,
        }
    }

    /// The index of a declared type, by name.
    pub fn type_index(&self, name: &str) -> Option<u32> {
        self.index.get(name).copied()
    }

    pub fn heap(&self, h: HeapType) -> Option<Heap> {
        match h {
            HeapType::Concrete(UnpackedIndex::Module(i)) => {
                Some(Heap::Type(self.names.get(i as usize)?))
            }
            _ => crate::instr::heap_of(h),
        }
    }

    pub fn ref_of(&self, r: wasmparser::RefType) -> Option<RefTy> {
        Some(RefTy {
            nullable: r.is_nullable(),
            heap: self.heap(r.heap_type())?,
        })
    }

    pub fn val_of(&self, v: wasmparser::ValType) -> Option<Val> {
        use wasmparser::ValType as V;
        Some(match v {
            V::I32 => Val::I32,
            V::I64 => Val::I64,
            V::F32 => Val::F32,
            V::F64 => Val::F64,
            V::V128 => Val::V128,
            V::Ref(r) => Val::Ref(self.ref_of(r)?),
        })
    }

    pub fn wasm_heap(&self, h: Heap) -> Option<HeapType> {
        match h {
            Heap::Type(n) => Some(HeapType::Concrete(UnpackedIndex::Module(
                self.type_index(n)?,
            ))),
            _ => Some(crate::instr::wasm_heap(h)),
        }
    }

    pub fn wasm_ref(&self, r: RefTy) -> Option<wasmparser::RefType> {
        wasmparser::RefType::new(r.nullable, self.wasm_heap(r.heap)?)
    }

    pub fn wasm_val(&self, v: Val) -> Option<wasmparser::ValType> {
        use wasmparser::ValType as V;
        Some(match v {
            Val::I32 => V::I32,
            Val::I64 => V::I64,
            Val::F32 => V::F32,
            Val::F64 => V::F64,
            Val::V128 => V::V128,
            Val::Ref(r) => V::Ref(self.wasm_ref(r)?),
        })
    }

    /// The top of the hierarchy a heap type is in: what ref.test and ref.cast take.
    pub fn top(&self, h: Heap) -> RefTy {
        let h = match h {
            Heap::Type(n) => self.info(n).map_or(Heap::Any, |(_, t)| t.kind()),
            h => h,
        };
        let heap = match h {
            Heap::Func | Heap::NoFunc => Heap::Func,
            Heap::Extern | Heap::NoExtern => Heap::Extern,
            Heap::Exn | Heap::NoExn => Heap::Exn,
            _ => Heap::Any,
        };
        RefTy {
            nullable: true,
            heap,
        }
    }

    fn info(&self, name: &str) -> Option<(u32, &TypeInfo)> {
        let i = self.type_index(name)?;
        Some((i, &self.defs[i as usize]))
    }

    /// True when every `a` reference is also a `b` reference.
    pub fn heap_sub(&self, a: Heap, b: Heap) -> bool {
        match (a, b) {
            (Heap::Type(x), Heap::Type(y)) => {
                let (Some((i, _)), Some((j, _))) = (self.info(x), self.info(y)) else {
                    return x == y;
                };
                let mut k = Some(i);
                while let Some(t) = k {
                    if self.canon[t as usize] == self.canon[j as usize] {
                        return true;
                    }
                    k = self.defs[t as usize].sup;
                }
                false
            }
            (Heap::Type(x), b) => self.info(x).is_some_and(|(_, t)| t.kind().sub(b)),
            (a, Heap::Type(y)) => self.info(y).is_some_and(|(_, t)| match a {
                Heap::None => matches!(t.kind(), Heap::Struct | Heap::Array),
                Heap::NoFunc => t.kind() == Heap::Func,
                _ => false,
            }),
            _ => a.sub(b),
        }
    }

    pub fn ref_sub(&self, a: RefTy, b: RefTy) -> bool {
        (b.nullable || !a.nullable) && self.heap_sub(a.heap, b.heap)
    }

    /// True when a value of type `got` can be used where `want` is expected.
    pub fn fits(&self, got: Ty, want: Ty) -> bool {
        match (got, want) {
            (Ty::Ref(a), Ty::Ref(b)) => self.ref_sub(a, b),
            _ => got == want,
        }
    }

    pub fn val_fits(&self, got: Val, want: Val) -> bool {
        match (got, want) {
            (Val::Ref(a), Val::Ref(b)) => self.ref_sub(a, b),
            _ => got == want,
        }
    }

    /// Gives each type a canonical id: two types get the same id when their
    /// rec groups are written the same, with references into the group
    /// counted from its start and references out of it by canonical id.
    fn canonicalize(&mut self) {
        self.canon = vec![0; self.defs.len()];
        let mut seen: HashMap<(String, u32), u32> = HashMap::new();
        let mut t = 0usize;
        while t < self.defs.len() {
            let (start, len) = self.defs[t].rec.unwrap_or((t as u32, 1));
            let (start, len) = (start as usize, len as usize);
            // An explicit group of one is the same as a bare type: only the encoding differs.
            let mut key = String::new();
            for k in start..start + len {
                key.push_str(&self.render(k, start, len));
                key.push(';');
            }
            for k in start..start + len {
                let id = *seen
                    .entry((key.clone(), (k - start) as u32))
                    .or_insert(k as u32);
                self.canon[k] = id;
            }
            t = start + len;
        }
    }

    fn render(&self, k: usize, start: usize, len: usize) -> String {
        let r = |i: u32| {
            let i = i as usize;
            if (start..start + len).contains(&i) {
                format!("R{}", i - start)
            } else {
                format!("C{}", self.canon.get(i).copied().unwrap_or(i as u32))
            }
        };
        let v = |x: Val| match x {
            Val::Ref(RefTy {
                nullable,
                heap: Heap::Type(n),
            }) => format!(
                "ref{}:{}",
                if nullable { "?" } else { "" },
                self.type_index(n).map_or(n.to_string(), r)
            ),
            other => format!("{other:?}"),
        };
        let f = |x: &FieldVal| {
            format!(
                "{}{}",
                if x.mutable { "mut " } else { "" },
                match x.st {
                    StorageVal::Val(t) => v(t),
                    other => format!("{other:?}"),
                }
            )
        };
        let d = &self.defs[k];
        let comp = match &d.comp {
            CompVal::Func(p, rs) => format!(
                "func({})({})",
                p.iter().map(|x| v(*x)).collect::<Vec<_>>().join(","),
                rs.iter().map(|x| v(*x)).collect::<Vec<_>>().join(",")
            ),
            CompVal::Struct(fs) => {
                format!("struct({})", fs.iter().map(f).collect::<Vec<_>>().join(","))
            }
            CompVal::Array(x) => format!("array({})", f(x)),
        };
        format!(
            "{}{}{}",
            if d.fin { "final " } else { "" },
            d.sup.map_or(String::new(), |s| format!("sub {} ", r(s))),
            comp
        )
    }
}
