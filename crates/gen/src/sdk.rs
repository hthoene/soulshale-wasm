//! What the SDKs of other languages (Go, C#) need beyond the bindings their standard tools
//! generate from the WIT: the callback table behind every callback export, the unpacking of
//! packed event records, which plain fields a handler changed, a subscribe function per event
//! kind and the ABI's constants. The languages' generators ([`crate::go`], [`crate::csharp`])
//! read the WIT as their binding generators do (resolved by `wit-parser`) and the model for
//! what WIT does not say (event kinds, packed records, constants).

use std::collections::BTreeMap;
use std::path::Path;

use wit_parser::{Function, InterfaceId, Resolve, Type, TypeDefKind, TypeId};

use crate::model::Model;

/// The resolved WIT of the guest package.
pub struct Wit {
    /// Everything the guest package reaches.
    pub resolve: Resolve,
    /// `soulshale:guest/callbacks`.
    pub callbacks: InterfaceId,
    /// `soulshale:guest/event-changes`.
    pub changes: InterfaceId,
}

/// Where a type is defined.
pub struct Owner {
    /// The package's name without its namespace (`events`, `menu-targets`, `guest`).
    pub package: String,
    /// The package's version (`2.36.0`); none for `soulshale:guest`.
    pub version: Option<String>,
    /// The interface (`api`, `types`).
    pub interface: String,
}

/// How a field travels in a packed block.
pub enum Packed {
    /// A number or `bool`, little-endian.
    Prim(Type),
    /// A `u32` length and UTF-8 bytes.
    Str,
    /// A `u32` count and the elements.
    List(Type),
    /// The fields in order.
    Record(TypeId),
}

/// An event kind a guest may subscribe to.
pub struct Kind {
    /// Its constant's name, e.g. `PLAYER_JOIN`.
    pub name: String,
    /// Its record.
    pub record: TypeId,
    /// The record travels packed.
    pub packed: bool,
    /// The record's `changed-…` import.
    pub changed: String,
}

impl Wit {
    /// Resolves the WIT folder `dir` (its root package is `soulshale:guest`).
    ///
    /// # Errors
    /// A WIT error, or a guest package without its interfaces.
    pub fn load(dir: &Path) -> Result<Wit, String> {
        let mut resolve = Resolve::default();
        let (package, _) = resolve.push_dir(dir).map_err(|e| format!("{e:?}"))?;
        let find = |name: &str| {
            resolve.packages[package]
                .interfaces
                .get(name)
                .copied()
                .ok_or_else(|| format!("the guest package has no interface `{name}`"))
        };
        let callbacks = find("callbacks")?;
        let changes = find("event-changes")?;
        Ok(Wit {
            resolve,
            callbacks,
            changes,
        })
    }

    /// The definition of a type, behind the aliases `use` makes.
    pub fn def(&self, mut id: TypeId) -> TypeId {
        while let TypeDefKind::Type(Type::Id(next)) = self.resolve.types[id].kind {
            id = next;
        }
        id
    }

    /// The kind of a type's definition.
    pub fn kind(&self, id: TypeId) -> &TypeDefKind {
        &self.resolve.types[self.def(id)].kind
    }

    /// The WIT name of a type's definition.
    pub fn name(&self, id: TypeId) -> String {
        self.resolve.types[self.def(id)]
            .name
            .clone()
            .unwrap_or_default()
    }

    /// Where a type is defined.
    ///
    /// # Errors
    /// A type outside an interface.
    pub fn owner(&self, id: TypeId) -> Result<Owner, String> {
        let def = &self.resolve.types[self.def(id)];
        let wit_parser::TypeOwner::Interface(i) = def.owner else {
            return Err(format!("{:?} is not defined in an interface", def.name));
        };
        let iface = &self.resolve.interfaces[i];
        let package = iface
            .package
            .map(|p| &self.resolve.packages[p].name)
            .ok_or("an interface without a package")?;
        Ok(Owner {
            package: package.name.clone(),
            version: package.version.as_ref().map(ToString::to_string),
            interface: iface.name.clone().unwrap_or_default(),
        })
    }

    /// The callback exports a callback table serves: all but `last-error` and
    /// `on-packed-inline`, in WIT order.
    pub fn exports(&self) -> impl Iterator<Item = &Function> {
        self.resolve.interfaces[self.callbacks]
            .functions
            .values()
            .filter(|f| f.name != "last-error" && f.name != "on-packed-inline")
    }

    /// The record fields of a record type.
    pub fn fields(&self, id: TypeId) -> &[wit_parser::Field] {
        match self.kind(id) {
            TypeDefKind::Record(r) => &r.fields,
            _ => &[],
        }
    }

    /// How a value of `t` travels in a packed block.
    ///
    /// # Errors
    /// A type the packed encoding does not have.
    pub fn packed(&self, t: &Type) -> Result<Packed, String> {
        match t {
            Type::String => Ok(Packed::Str),
            Type::Id(id) => match self.kind(*id) {
                TypeDefKind::Record(_) => Ok(Packed::Record(self.def(*id))),
                TypeDefKind::List(inner) => Ok(Packed::List(*inner)),
                TypeDefKind::Type(inner) => self.packed(inner),
                other => Err(format!("{other:?} in a packed record")),
            },
            Type::Char | Type::ErrorContext => Err(format!("{t:?} in a packed record")),
            prim => Ok(Packed::Prim(*prim)),
        }
    }

    /// Whether a value of `t` is plain data a handler changes in place (numbers, `bool`,
    /// records of them); strings and lists are not written back.
    pub fn plain(&self, t: &Type) -> bool {
        match t {
            Type::String | Type::Char | Type::ErrorContext => false,
            Type::Id(id) => match self.kind(*id) {
                TypeDefKind::Record(_) => true,
                TypeDefKind::Type(inner) => self.plain(inner),
                _ => false,
            },
            _ => true,
        }
    }

    /// The parameter type of a function of `event-changes`.
    fn changed_record(&self, name: &str) -> Result<TypeId, String> {
        let f = self.resolve.interfaces[self.changes]
            .functions
            .get(name)
            .ok_or_else(|| format!("event-changes has no `{name}`"))?;
        match f.params.first().map(|p| p.ty) {
            Some(Type::Id(id)) => Ok(self.def(id)),
            _ => Err(format!("`{name}` takes no record")),
        }
    }

    /// The event kinds guests may subscribe to, in the model's order.
    ///
    /// # Errors
    /// An event record the WIT lacks.
    pub fn kinds(&self, model: &Model) -> Result<Vec<Kind>, String> {
        let mut out = Vec::new();
        for k in model.events.iter().filter(|k| k.excluded.is_none()) {
            let changed = crate::wit::event_changed(&k.record);
            out.push(Kind {
                name: k.name.clone(),
                record: self.changed_record(&changed)?,
                packed: crate::packed::is_packed(model, &k.record),
                changed,
            });
        }
        Ok(out)
    }

    /// The records of event kinds and every record in them, by WIT name: what needs an unpack
    /// and a change check.
    ///
    /// # Errors
    /// Two records of one name in different packages.
    pub fn event_records(&self, kinds: &[Kind]) -> Result<BTreeMap<String, TypeId>, String> {
        let mut out = BTreeMap::new();
        for k in kinds {
            self.walk(k.record, &mut out)?;
        }
        Ok(out)
    }

    fn walk(&self, id: TypeId, out: &mut BTreeMap<String, TypeId>) -> Result<(), String> {
        let id = self.def(id);
        let name = self.name(id);
        match out.insert(name.clone(), id) {
            Some(old) if old != id => return Err(format!("two records named `{name}`")),
            Some(_) => return Ok(()),
            None => {}
        }
        for f in self.fields(id) {
            let mut t = f.ty;
            if let Ok(Packed::List(inner)) = self.packed(&t) {
                t = inner;
            }
            if let Type::Id(inner) = t
                && matches!(self.kind(inner), TypeDefKind::Record(_))
            {
                self.walk(inner, out)?;
            }
        }
        Ok(())
    }
}

/// A constant of the ABI: (group, name, Rust type, value), e.g. (`event`, `PLAYER_JOIN`,
/// `u32`, 33), of the core and every interface guests reach.
///
/// # Errors
/// A constant of a type the SDKs do not map, or one name with two values.
pub fn constants(model: &Model) -> Result<Vec<(String, String, &'static str, i64)>, String> {
    let mut all = soulshale_abi::CORE.consts.to_vec();
    for i in model.interfaces.iter().filter(|i| !i.excluded()) {
        all.extend_from_slice(i.consts);
    }
    let mut seen: BTreeMap<String, i64> = BTreeMap::new();
    let mut out = Vec::new();
    for c in all {
        let (group, name) = c
            .name
            .split_once("::")
            .ok_or_else(|| format!("constant `{}` without a group", c.name))?;
        let ty = match c.ty {
            "u8" | "u16" | "u32" | "u64" | "i32" | "i64" => c.ty,
            "Status" => "i32",
            alias => match model.aliases.get(alias) {
                Some(p) if !p.is_float() => p.rust(),
                Some(_) => return Err(format!("constant `{}` of type `{alias}`", c.name)),
                // A handle (`item_stack::EMPTY`).
                None if model
                    .handles
                    .iter()
                    .any(|h| h.name == crate::names::kebab(alias)) =>
                {
                    "u64"
                }
                None => return Err(format!("constant `{}` of type `{alias}`", c.name)),
            },
        };
        match seen.insert(c.name.to_owned(), c.value) {
            Some(v) if v != c.value => {
                return Err(format!("constant `{}` has two values", c.name));
            }
            Some(_) => continue,
            None => {}
        }
        out.push((group.to_owned(), name.to_owned(), ty, c.value));
    }
    Ok(out)
}

/// `UpperCamel` of a kebab, snake or screaming-snake name.
pub fn pascal(name: &str) -> String {
    name.to_ascii_lowercase()
        .split(['-', '_'])
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_ascii_uppercase().to_string() + c.as_str())
                .unwrap_or_default()
        })
        .collect()
}

/// `lowerCamel` of a kebab name.
pub fn camel(name: &str) -> String {
    let p = pascal(name);
    let mut c = p.chars();
    c.next()
        .map(|f| f.to_ascii_lowercase().to_string() + c.as_str())
        .unwrap_or_default()
}
