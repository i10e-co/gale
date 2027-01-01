//! Static structural derivation. Resolve the concrete shape once, and bind
//! private type aliases by identity (never by the caller's spelling). Derived
//! functions use normal Gale checking, ownership, throws and backend lowering.
use crate::program::*;
use crate::resolve::{Resolver, Sym};
use crate::typed::{Arg, Block, Body, Callee, Expr, ExprKind, FnId, Local, Place, Stmt};
use crate::types::{FLOAT, INT, Ty};
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use syntax::ast::Item;
use syntax::token::Span;

#[derive(Default)]
pub(crate) struct Derivations {
    helpers: HashMap<Ty, Helpers>,
    roots: Vec<(FnId, Vec<Ty>, FileId, Span)>,
    edges: HashMap<FnId, Vec<(FnId, Vec<Ty>)>>,
    interfaces: HashMap<FnId, Vec<(Ty, String)>>,
    pub(crate) deferred: bool,
}

struct Helpers {
    write: FnId,
    parse: FnId,
    codec: FnId,
    schema: String,
}

pub(crate) fn handles(key: &str) -> bool {
    matches!(key, "typeName" | "fieldNames" | "codec" | "stringify" | "decode" | "schema" | "typed")
}

impl Derivations {
    // Record generic call edges during checking (including calls in lambdas
    // and named function values). Concrete edges are independent roots.
    pub(crate) fn record(&mut self, owner: Option<FnId>, id: FnId, args: &[Ty], file: FileId, span: Span) {
        if args.is_empty() || args.iter().any(Ty::has_error) {
            return;
        }
        if args.iter().any(Ty::has_params) {
            if let Some(owner) = owner {
                self.edges.entry(owner).or_default().push((id, args.to_vec()));
            }
        } else {
            self.roots.push((id, args.to_vec(), file, span));
        }
    }

    pub(crate) fn interface(&mut self, owner: FnId, ty: Ty, name: String) {
        self.interfaces.entry(owner).or_default().push((ty, name));
    }

    pub(crate) fn specialize(&mut self, r: &mut Resolver) {
        if !self.deferred || r.prog.has_errors() {
            return;
        }
        let mut seen = HashSet::new();
        let mut pending = std::mem::take(&mut self.roots);
        while let Some((id, args, file, span)) = pending.pop() {
            if !seen.insert((id, args.clone())) {
                continue;
            }
            let mut size = 0;
            for arg in &args {
                arg.walk(&mut |_| size += 1);
            }
            if size > 512 || seen.len() > 65536 {
                r.error(file, span, "generic specialization too complex for derivation");
                return;
            }
            let def = &r.prog.fns[id];
            let subst = def.generics.iter().copied().zip(args.iter().cloned()).collect();
            if let FnKind::Intrinsic(key) = &def.kind {
                if !handles(key) {
                    continue;
                }
                let mut wrapper = def.clone();
                let key = key.clone();
                wrapper.ret = wrapper.ret.subst(&subst);
                let mut body = Body::default();
                let mut values = Vec::new();
                for (root, p) in wrapper.params.iter_mut().enumerate() {
                    p.ty = p.ty.subst(&subst);
                    let ty = p.ty.clone();
                    body.locals.push(Local { name: p.name.clone(), ty: ty.clone(), mutable: false, by_ref: false });
                    body.params.push(root);
                    let place = Place { root, projs: vec![], ty: ty.clone() };
                    values.push(Arg::Value(Expr::new(ExprKind::Read(place), ty, span)));
                }
                let expr = match self.lower(r, &key, &args, values, wrapper.ret.clone(), span) {
                    Ok(expr) => expr,
                    Err(e) => {
                        r.error_help(file, span, e, "pass a custom Codec<T> for a different representation");
                        continue;
                    }
                };
                // Direct calls (including throwing decode) already have a
                // concrete entry point. Constants and typed routes need one.
                let target = if let ExprKind::Call { callee: Callee::Fn { id, .. }, .. } = expr.kind {
                    id
                } else {
                    body.block = Block { stmts: vec![Stmt::Return(Some(expr))], tail: None };
                    wrapper.kind = FnKind::Gale;
                    wrapper.generics.clear();
                    wrapper.exported = false;
                    wrapper.body = Some(body);
                    let target = r.prog.fns.len();
                    r.prog.fns.push(wrapper);
                    target
                };
                r.prog.derived.entry(id).or_default().insert(args, target);
                continue;
            }
            for (next, types) in self.edges.get(&id).into_iter().flatten() {
                pending.push((*next, types.iter().map(|t| t.subst(&subst)).collect(), file, span));
            }
            for (ty, name) in self.interfaces.get(&id).into_iter().flatten() {
                if let Some((next, s)) = r.prog.lookup_methods(&ty.subst(&subst), name).first() {
                    let args =
                        r.prog.fns[*next].generics.iter().map(|g| s.get(g).cloned().unwrap_or(Ty::Error)).collect();
                    pending.push((*next, args, file, span));
                }
            }
        }
    }

    pub(crate) fn lower(
        &mut self,
        r: &mut Resolver,
        key: &str,
        types: &[Ty],
        args: Vec<Arg>,
        ret: Ty,
        span: Span,
    ) -> Result<Expr, String> {
        if types.iter().any(Ty::has_params) {
            return Err(format!("`{key}` needs concrete types; pass a codec into generic code"));
        }
        let string = |s| Expr::new(ExprKind::Str(s), Ty::Str, span);
        let call =
            |id, args, ty| Expr::new(ExprKind::Call { callee: Callee::Fn { id, targs: vec![] }, args }, ty, span);
        let Some(ty) = types.first() else { return Err("missing derivation type".into()) };
        if key == "typeName" {
            return Ok(string(r.prog.display(ty)));
        }
        if key == "fieldNames" {
            let fields = r
                .prog
                .fields(ty)
                .ok_or_else(|| format!("`fieldNames` requires a record, found `{}`", r.prog.display(ty)))?;
            return Ok(Expr::new(ExprKind::Array(fields.into_iter().map(|(n, _)| string(n)).collect()), ret, span));
        }
        for t in types {
            if !self.helpers.contains_key(t) {
                let helper =
                    derive(r, t).map_err(|e| format!("cannot derive `{key}` for `{}`: {e}", r.prog.display(t)))?;
                self.helpers.insert(t.clone(), helper);
            }
        }
        let h = &self.helpers[ty];
        match key {
            "schema" => Ok(string(h.schema.clone())),
            "stringify" => Ok(call(h.write, args, ret)),
            "decode" => Ok(call(h.parse, args, ret)),
            "codec" => Ok(call(h.codec, args, ret)),
            "typed" if types.len() == 2 => {
                let Some(Arg::Value(route)) = args.into_iter().next() else { return Err("expected a route".into()) };
                let mut fields = vec![route];
                for t in types {
                    let id = self.helpers[t].codec;
                    fields.push(call(id, vec![], r.prog.fns[id].ret.clone()));
                }
                Ok(Expr::new(ExprKind::Struct(fields), ret, span))
            }
            _ => Err("invalid derivation arguments".into()),
        }
    }
}

// A helper module has a private environment. User types that share a name,
// including non-exported nested types, cannot capture one another or helpers.
fn derive(r: &mut Resolver, ty: &Ty) -> Result<Helpers, String> {
    let mut g = Generator::default();
    let (root, mut schema) = g.visit(r.prog, ty, "$")?;
    if !g.refs.is_empty() {
        schema.pop(); // attach definitions without hiding top-level properties
        schema.push_str(r#","$defs":{"#);
        for (n, i) in g.refs.iter().enumerate() {
            let sub = &g.done[&g.types[*i]].1;
            write!(schema, r#"{}"D{i}":{sub}"#, if n == 0 { "" } else { "," }).unwrap();
            if schema.len() + 2 > 1_048_576 {
                return Err("$: recursive schema exceeds 1 MiB".into());
            }
        }
        schema.push_str("}}");
    }
    schema.insert_str(1, r#""$schema":"https://json-schema.org/draft/2020-12/schema","#);
    if schema.len() > 1_048_576 {
        return Err("$: schema exceeds 1 MiB".into());
    }
    if root != 0 {
        return Err("invalid root type".into());
    }
    writeln!(
        g.src,
        r#"
function parseRoot(source: string): D0 throws JsonError {{
  return try read0(try parse(source), "$")
}}
function decodeRoot(source: string): Decoded<D0> {{
  const value = catch (parseRoot(source)) {{ e => {{ return {{ value: null, error: e.message }} }} }}
  return decodedValue<D0>(value)
}}
function makeCodec(): Codec<D0> {{
  return {{ encode: write0, decode: decodeRoot, schema: {schema:?} }}
}}"#
    )
    .unwrap();
    let (module, errors) = syntax::parse(&g.src);
    if let Some(e) = errors.first() {
        return Err(format!("invalid derived function: {}", e.message));
    }
    let file = r.prog.files.len();
    let mut imports = HashMap::new();
    for (id, source) in r.prog.files.iter().enumerate() {
        if matches!(source.path.as_str(), "std/json" | "std/codec") {
            for (name, (sym, public)) in &r.env.own[id] {
                if *public {
                    imports.insert(name.clone(), *sym);
                }
            }
        }
    }
    r.env.imported.push(imports);
    let mut symbols = HashMap::new();
    for (i, t) in g.types.into_iter().enumerate() {
        let name = format!("D{i}");
        symbols.insert(name.clone(), (Sym::Type(r.prog.types.len()), false));
        r.prog.types.push(TypeDef {
            name,
            file,
            generics: vec![],
            kind: TypeDefKind::Alias(t),
            c_layout: false,
            span: Span::default(),
            exported: false,
        });
    }
    let start = r.prog.fns.len();
    for item in &module.items {
        if let Item::Function(f) = item {
            let id = r.add_fn(file, f, None, FnKind::Gale);
            symbols.insert(f.name.name.clone(), (Sym::Fn(id), false));
        }
    }
    let lookup = |name: &str| match symbols.get(name) {
        Some((Sym::Fn(id), _)) => Ok(*id),
        _ => Err(format!("missing derived function `{name}`")),
    };
    let helpers =
        Helpers { write: lookup("write0")?, parse: lookup("parseRoot")?, codec: lookup("makeCodec")?, schema };
    r.prog.files.push(SourceFile { path: format!("<derived:{file}>"), src: g.src, module, is_std: true });
    r.env.own.push(symbols);
    r.resolve_functions(start);
    Ok(helpers)
}

#[derive(Default)]
struct Generator {
    types: Vec<Ty>,
    done: HashMap<Ty, (usize, String)>,
    active: HashMap<Ty, usize>,
    refs: std::collections::BTreeSet<usize>,
    src: String,
}

impl Generator {
    fn visit(&mut self, p: &Program, t: &Ty, path: &str) -> Result<(usize, String), String> {
        if let Some(pair) = self.done.get(t) {
            return Ok(pair.clone());
        }
        if let Some(&i) = self.active.get(t) {
            self.refs.insert(i);
            return Ok((i, format!(r##"{{"$ref":"#/$defs/D{i}"}}"##)));
        }
        // A changing type parameter can grow exponentially even at low depth
        // (e.g. Tree<Pair<T,T>>). Bound each node before expanding its fields.
        let mut size = 0;
        t.walk(&mut |_| size += 1);
        if self.active.len() >= 64 || self.types.len() >= 4096 || size > 16384 {
            return Err(format!("{path}: JSON shape too complex"));
        }
        let i = self.types.len();
        self.active.insert(t.clone(), i);
        self.types.push(t.clone());
        let (read, write, schema) = self.shape(p, t, path)?;
        if schema.len() > 1_048_576 {
            return Err(format!("{path}: inline schema exceeds 1 MiB"));
        }
        writeln!(
            self.src,
            r#"
function read{i}(doc: Document, path: string): D{i} throws JsonError {{
{read}
}}
function write{i}(value: D{i}): string {{
{write}
}}"#
        )
        .unwrap();
        self.active.remove(t);
        self.done.insert(t.clone(), (i, schema.clone()));
        Ok((i, schema))
    }

    fn shape(&mut self, p: &Program, t: &Ty, path: &str) -> Result<(String, String, String), String> {
        let primitive = match t {
            Ty::Str => Some(("String", "quote", r#"{"type":"string"}"#)),
            Ty::Bool => Some(("Bool", "string", r#"{"type":"boolean"}"#)),
            &INT => Some((
                "Int",
                "string",
                r#"{"type":"integer","minimum":-9223372036854775808,"maximum":9223372036854775807}"#,
            )),
            &FLOAT => Some(("Float", "string", r#"{"type":"number"}"#)),
            _ => None,
        };
        if let Some((reader, writer, schema)) = primitive {
            return Ok((
                format!("return try codec{reader}(doc, path)"),
                format!("return {writer}(value)"),
                schema.into(),
            ));
        }
        if let Ty::Lit(text) = t {
            if text.chars().any(char::is_control) {
                return Err(format!("{path}: JSON tags cannot contain control characters"));
            }
            // JSON escapes for quote and backslash are also valid Gale escapes.
            // Avoid Rust Debug's non-JSON `\u{...}` for printable Unicode.
            let quoted = format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""));
            let schema = format!(r#"{{"type":"string","const":{quoted}}}"#);
            return Ok((
                format!(
                    r#"if ((try codecString(doc, path)) != {quoted}) throw {{ offset: 0, message: path + ": wrong tag" }}
  return {quoted}"#
                ),
                format!("return {quoted:?}"),
                schema,
            ));
        }
        if let Ty::Array(elem) = t {
            let (idx, schema) = self.visit(p, elem, &format!("{path}[]"))?;
            return Ok((
                format!(
                    r#"let items: D{idx}[] = []
  const count = try codecArray(doc, path)
  for (let i = 0; i < count; i++) {{
    items.push(try read{idx}(codecItem(doc, i), path + "[" + string(i) + "]"))
  }}
  return items"#
                ),
                format!(
                    r#"let parts: string[] = []
  for (const item of value) parts.push(write{idx}(item))
  return "[" + parts.join(",") + "]""#
                ),
                format!(r#"{{"type":"array","items":{schema}}}"#),
            ));
        }
        if let Some(fields) = p.fields(t) {
            if let Ty::Adt(id, _) = t
                && p.files[p.types[*id].file].is_std
            {
                return Err(format!("{path}: standard library type `{}` has no public wire shape", p.display(t)));
            }
            let mut read = format!("try codecObject(doc, {}, path)\n", fields.len());
            let mut write = String::from("let out = \"{\"\n");
            let mut values = vec![];
            let mut required = vec![];
            let mut props = String::new();
            for (i, (name, ty)) in fields.iter().enumerate() {
                let (idx, schema) = self.visit(p, ty, &format!("{path}.{name}"))?;
                let sep = if i == 0 { "" } else { "," };
                write!(props, r#"{sep}"{name}":{schema}"#).unwrap();
                if props.len() > 1_048_576 {
                    return Err(format!("{path}: inline schema exceeds 1 MiB"));
                }
                required.push(format!("\"{name}\""));
                writeln!(
                    read,
                    r#"  const v{i} = try read{idx}(try codecField(doc, "{name}", path), path + ".{name}")"#
                )
                .unwrap();
                values.push(format!("{name}: v{i}"));
                writeln!(
                    write,
                    r#"  out += "{sep}\"{name}\":"
  out += write{idx}(value.{name})"#
                )
                .unwrap();
            }
            write!(read, "  return {{ {} }}", values.join(", ")).unwrap();
            write.push_str("  return out + \"}\"");
            let schema = format!(
                r#"{{"type":"object","properties":{{{props}}},"required":[{}],"additionalProperties":false}}"#,
                required.join(",")
            );
            return Ok((read, write, schema));
        }
        if let Some(variants) = p.variants(t) {
            let mut unique = HashSet::new();
            for variant in &variants {
                if !unique.insert(variant) {
                    return Err(format!(
                        "{path}: duplicate JSON union variant `{}` after type substitution",
                        p.display(variant)
                    ));
                }
            }
            if variants.len() != 2 || !variants.contains(&Ty::Null) {
                return self.union(p, &variants, path);
            }
            let (idx, schema) = self.visit(p, &p.without_null(t), path)?;
            return Ok((
                format!("if (codecNull(doc)) return null\n  return try read{idx}(doc, path)"),
                format!("if (value == null) return \"null\"\n  return write{idx}(value)"),
                format!(r#"{{"anyOf":[{schema},{{"type":"null"}}]}}"#),
            ));
        }
        Err(format!("{path}: unsupported JSON type `{}`", p.display(t)))
    }

    // Dispatch by an unambiguous wire discriminator, never by accepting the
    // first variant that happens to decode. A bad payload keeps its field path.
    fn union(&mut self, p: &Program, variants: &[Ty], path: &str) -> Result<(String, String, String), String> {
        let tags: Vec<_> = variants.iter().filter(|v| **v != Ty::Null).collect();
        let Some(first) = tags.first() else { return Err(format!("{path}: empty union")) };
        let key = if tags.iter().all(|v| matches!(v, Ty::Lit(_))) {
            None
        } else {
            let common = p.fields(first).unwrap_or_default().into_iter().find_map(|(key, _)| {
                let values: HashSet<_> = tags
                    .iter()
                    .filter_map(|t| {
                        let (_, Ty::Lit(value)) = p.fields(t)?.into_iter().find(|(k, _)| *k == key)? else {
                            return None;
                        };
                        Some(value)
                    })
                    .collect();
                (values.len() == tags.len()).then_some(key)
            });
            if common.is_none() {
                return self.mixed_union(p, variants, path);
            }
            common
        };
        let mut read = String::new();
        let mut write = String::from("return match (value) {\n");
        let mut schemas = vec![];
        if variants.contains(&Ty::Null) {
            read.push_str("if (codecNull(doc)) return null\n");
            write.push_str("    null => \"null\",\n");
            schemas.push(r#"{"type":"null"}"#.into());
        }
        if let Some(name) = &key {
            writeln!(read, r#"  const tag = try codecString(try codecField(doc, "{name}", path), path + ".{name}")"#)
                .unwrap();
        } else {
            read.push_str("  const tag = try codecString(doc, path)\n");
        }
        let mut size = 0;
        for variant in tags {
            let tag = if let Some(name) = &key {
                p.fields(variant).and_then(|fields| fields.into_iter().find(|(k, _)| k == name).map(|(_, v)| v))
            } else {
                Some(variant.clone())
            };
            let Some(Ty::Lit(text)) = tag else { return Err(format!("{path}: missing literal tag")) };
            let (idx, schema) = self.visit(p, variant, path)?;
            size += schema.len();
            if size > 1_048_576 {
                return Err(format!("{path}: inline schema exceeds 1 MiB"));
            }
            schemas.push(schema);
            writeln!(read, "  if (tag == {text:?}) return try read{idx}(doc, path)").unwrap();
            writeln!(write, "    item as D{idx} => write{idx}(item),").unwrap();
        }
        let suffix = key.map(|k| format!(".{k}")).unwrap_or_default();
        write!(read, r#"  throw {{ offset: 0, message: path + "{suffix}: unknown tag" }}"#).unwrap();
        write.push_str("  }");
        Ok((read, write, format!(r#"{{"anyOf":[{}]}}"#, schemas.join(","))))
    }

    // Different JSON token kinds need no wrapper. For overlapping shapes
    // encode the variant explicitly: trying decoders in order loses identity
    // for e.g. int | float, empty arrays or records with identical fields.
    fn mixed_union(&mut self, p: &Program, variants: &[Ty], path: &str) -> Result<(String, String, String), String> {
        let kinds: Vec<_> = variants
            .iter()
            .map(|ty| match ty {
                Ty::Null => "null",
                Ty::Str | Ty::Lit(_) => "string",
                Ty::Array(_) => "array",
                Ty::Bool => "boolean",
                Ty::Int(_) | Ty::Float(_) => "number",
                _ if p.fields(ty).is_some() => "object",
                _ => "",
            })
            .collect();
        let tagged = kinds.contains(&"") || kinds.iter().collect::<HashSet<_>>().len() != kinds.len();
        let mut read = String::new();
        let mut write = String::from("return match (value) {\n");
        let mut schemas = vec![];
        if variants.contains(&Ty::Null) {
            read.push_str("if (codecNull(doc)) return null\n");
            write.push_str("    null => \"null\",\n");
            schemas.push(r#"{"type":"null"}"#.to_owned());
        }
        if tagged {
            read.push_str(
                r#"  try codecObject(doc, 2, path)
  const tag = try codecString(try codecField(doc, "variant", path), path + ".variant")
  const payload = try codecField(doc, "value", path)
"#,
            );
        } else {
            read.push_str("  const kind = codecKind(doc)\n");
        }
        let mut size = 0;
        for (i, ty) in variants.iter().enumerate() {
            if *ty == Ty::Null {
                continue;
            }
            let (idx, mut schema) = self.visit(p, ty, &format!("{path}<{}>", p.display(ty)))?;
            if tagged {
                writeln!(read, r#"  if (tag == "{i}") return try read{idx}(payload, path + ".value")"#).unwrap();
                writeln!(
                    write,
                    r#"    item as D{idx} => "{{\"variant\":\"{i}\",\"value\":" + write{idx}(item) + "}}","#
                )
                .unwrap();
                schema = format!(
                    r#"{{"type":"object","properties":{{"variant":{{"type":"string","const":"{i}"}},"value":{schema}}},"required":["variant","value"],"additionalProperties":false}}"#
                );
            } else {
                writeln!(read, "  if (kind == {:?}) return try read{idx}(doc, path)", kinds[i]).unwrap();
                writeln!(write, "    item as D{idx} => write{idx}(item),").unwrap();
            }
            size += schema.len();
            if size > 1_048_576 {
                return Err(format!("{path}: inline schema exceeds 1 MiB"));
            }
            schemas.push(schema);
        }
        let message = if tagged { ".variant: unknown variant" } else { ": no matching union variant" };
        write!(read, r#"  throw {{ offset: 0, message: path + "{message}" }}"#).unwrap();
        write.push_str("  }");
        Ok((read, write, format!(r#"{{"anyOf":[{}]}}"#, schemas.join(","))))
    }
}
