//! Type checking and Hindley–Milner-style inference for Ember.
//!
//! Function signatures, structs, enums, traits and impls are collected first
//! so declarations may reference each other in any order. Function bodies are
//! then checked with unification over the full [`Type`] language (composites,
//! closures, channels, tasks). Inference variables never escape into the
//! typed IR: a final pass replaces any remaining variable with `Int`.
//!
//! Generic functions are monomorphized on demand: each call substitutes its
//! inferred concrete argument types into the function declaration, registers a
//! synthetic concrete function, and queues it for checking. Generic structs
//! and enums are instantiated the same way into the concrete registries.

mod infer;

use ember_ast::*;
use infer::Infer;
use std::collections::{HashMap, HashSet, VecDeque};

/// Type-check `program`, producing the typed IR or a list of diagnostics.
pub fn check(program: &Program) -> Result<TypedProgram, Vec<Diagnostic>> {
    check_with_warnings(program).0
}

/// Like [`check`], and also return non-fatal warnings (for example a
/// non-exhaustive `match`). Warnings never stop compilation.
pub fn check_with_warnings(
    program: &Program,
) -> (Result<TypedProgram, Vec<Diagnostic>>, Vec<Diagnostic>) {
    let mut c = Checker::new();
    c.run(program);
    let warnings = std::mem::take(&mut c.warnings);
    if c.diags.is_empty() {
        (
            Ok(TypedProgram {
                fns: c.fns,
                structs: c.instantiated_structs.into_values().collect(),
                enums: c.instantiated_enums.into_values().collect(),
                copy_types: c.copy_types,
            }),
            warnings,
        )
    } else {
        (Err(c.diags), warnings)
    }
}

fn diag(message: impl Into<String>, span: Span) -> Diagnostic {
    Diagnostic::new("type", message, Some(span))
}

fn builtin_enum_decl(name: &str, generics: &[&str], variants: &[(&str, &[&str])]) -> EnumDecl {
    let sp = Span::default();
    EnumDecl {
        name: name.to_string(),
        name_span: sp,
        generics: generics
            .iter()
            .map(|g| GenericParam {
                name: (*g).to_string(),
                bounds: Vec::new(),
                span: sp,
            })
            .collect(),
        variants: variants
            .iter()
            .map(|(v, fields)| VariantDecl {
                name: (*v).to_string(),
                name_span: sp,
                fields: fields.iter().map(|f| TypeExpr::plain(*f, sp)).collect(),
                span: sp,
            })
            .collect(),
        span: sp,
    }
}

/// True when the pattern matches every value of its type (bindings, wildcards,
/// and variant patterns whose fields are all irrefutable).
fn pattern_is_irrefutable(p: &TypedPattern) -> bool {
    match &p.kind {
        TypedPatternKind::Wildcard | TypedPatternKind::Binding { .. } => true,
        TypedPatternKind::Variant { fields, .. } => {
            fields.iter().all(pattern_is_irrefutable)
        }
        TypedPatternKind::Tuple(fields) => fields.iter().all(pattern_is_irrefutable),
    }
}

fn is_builtin_fn(name: &str) -> bool {
    std_builtin_index(name).is_some()
        || matches!(
            name,
            "print" | "print_debug" | "len" | "push" | "spawn" | "await" | "channel" | "send" | "recv"
                | "close" | "str" | "to_int" | "to_float" | "parse_int" | "parse_float"
                | "format_float" | "assert" | "clone"
                | "try_send" | "try_recv" | "channel_bounded" | "send_timeout" | "recv_timeout"
                | "cancel" | "is_cancelled" | "is_finished" | "await_timeout" | "detach"
                | "scope_new" | "scope_attach" | "scope_wait" | "scope_cancel"
        )
}

fn is_builtin_trait(name: &str) -> bool {
    matches!(name, "Add" | "Sub" | "Mul" | "Div" | "Rem" | "Eq" | "Ord" | "Copy")
}

#[derive(Clone)]
struct FnSig {
    params: Vec<Type>,
    ret: Type,
}

#[derive(Clone)]
struct LocalInfo {
    id: LocalId,
    name: String,
    ty: Type,
    mutable: bool,
    frame_depth: usize,
}

struct CaptureFrame {
    captures: Vec<TypedCapture>,
    seen: HashSet<LocalId>,
}

struct Checker {
    diags: Vec<Diagnostic>,
    warnings: Vec<Diagnostic>,
    loop_depth: usize,
    infer: Infer,

    structs_src: HashMap<String, StructDecl>,
    enums_src: HashMap<String, EnumDecl>,
    traits: HashSet<String>,
    trait_decls: HashMap<String, TraitDecl>,
    trait_impls: HashSet<(Type, String)>,

    /// Signatures of concrete functions (top-level, impl methods, synthetic).
    sigs: HashMap<String, FnSig>,
    /// Uninstantiated generic function templates.
    generic_fns: HashMap<String, FnDecl>,
    /// Source name -> internal names of its overloads (first is the base name).
    overloads: HashMap<String, Vec<String>>,
    /// Internal function name -> source display name.
    fn_display: HashMap<String, String>,
    /// Typed default parameter expressions, indexed like the signature params.
    defaults: HashMap<String, Vec<Option<TypedExpr>>>,
    /// Parameters of concrete functions whose defaults still need checking.
    default_jobs: Vec<(String, Vec<Param>)>,
    /// Methods callable on a concrete receiver type.
    methods: HashMap<(Type, String), Vec<String>>,
    /// Generic method templates keyed by (struct name, method name).
    generic_methods: HashMap<(String, String), String>,
    /// Types that opted into `Copy` via `impl Copy for T`.
    copy_types: HashSet<String>,
    queue: VecDeque<FnDecl>,
    fn_self: HashMap<String, Type>,
    fns: Vec<TypedFn>,

    instantiated_structs: HashMap<String, TypedStruct>,
    instantiated_enums: HashMap<String, TypedEnum>,
    visiting: HashSet<String>,

    // Per-function state.
    scopes: Vec<HashMap<String, LocalInfo>>,
    next_id: LocalId,
    ret_ty: Type,
    current_self: Option<Type>,
    frames: Vec<CaptureFrame>,
}

impl Checker {
    fn new() -> Self {
        Checker {
            diags: Vec::new(),
            warnings: Vec::new(),
            loop_depth: 0,
            infer: Infer::default(),
            structs_src: HashMap::new(),
            enums_src: HashMap::new(),
            traits: HashSet::new(),
            trait_decls: HashMap::new(),
            trait_impls: HashSet::new(),
            sigs: HashMap::new(),
            generic_fns: HashMap::new(),
            overloads: HashMap::new(),
            fn_display: HashMap::new(),
            defaults: HashMap::new(),
            default_jobs: Vec::new(),
            methods: HashMap::new(),
            generic_methods: HashMap::new(),
            copy_types: HashSet::new(),
            queue: VecDeque::new(),
            fn_self: HashMap::new(),
            fns: Vec::new(),
            instantiated_structs: HashMap::new(),
            instantiated_enums: HashMap::new(),
            visiting: HashSet::new(),
            scopes: Vec::new(),
            next_id: 0,
            ret_ty: Type::Unit,
            current_self: None,
            frames: Vec::new(),
        }
    }

    fn run(&mut self, program: &Program) {
        for s in &program.structs {
            if self.structs_src.insert(s.name.clone(), s.clone()).is_some() {
                self.diags.push(diag(format!("duplicate struct `{}`", s.name), s.name_span));
            }
        }
        for e in &program.enums {
            if self.enums_src.insert(e.name.clone(), e.clone()).is_some() {
                self.diags.push(diag(format!("duplicate enum `{}`", e.name), e.name_span));
            }
        }
        for t in &program.traits {
            self.traits.insert(t.name.clone());
            self.trait_decls.insert(t.name.clone(), t.clone());
        }
        self.add_builtin_enums();
        self.validate_generic_bounds(program);

        // Instantiate every declaration once with placeholder arguments. This
        // validates field/variant types and detects recursive declarations even
        // if they are never referenced by a function.
        let all_structs: Vec<(String, usize)> = program
            .structs
            .iter()
            .map(|s| (s.name.clone(), s.generics.len()))
            .collect();
        for (name, arity) in all_structs {
            self.ensure_struct(&name, vec![Type::Int; arity], Span::default());
        }
        let all_enums: Vec<(String, usize)> = program
            .enums
            .iter()
            .map(|e| (e.name.clone(), e.generics.len()))
            .collect();
        for (name, arity) in all_enums {
            self.ensure_enum(&name, vec![Type::Int; arity], Span::default());
        }

        for f in &program.items {
            let name = f.name.clone();
            if is_builtin_fn(&name) {
                self.diags.push(diag(
                    format!("cannot redefine builtin function `{name}`"),
                    f.name_span,
                ));
                continue;
            }
            if !f.generics.is_empty() {
                if self.generic_fns.contains_key(&name)
                    || self.overloads.contains_key(&name)
                    || self.sigs.contains_key(&name)
                {
                    self.diags.push(diag(format!("duplicate function `{name}`"), f.name_span));
                    continue;
                }
                for p in &f.params {
                    if p.default.is_some() {
                        self.diags.push(diag(
                            format!(
                                "default parameter values are not supported on generic function `{name}`"
                            ),
                            p.span,
                        ));
                    }
                }
                self.generic_fns.insert(name.clone(), f.clone());
            } else {
                if self.generic_fns.contains_key(&name) {
                    self.diags.push(diag(format!("duplicate function `{name}`"), f.name_span));
                    continue;
                }
                let sig = self.signature_of(f, None);
                let existing = self.overloads.get(&name).cloned().unwrap_or_default();
                let dup = existing.iter().any(|internal| {
                    let esig = &self.sigs[internal];
                    esig.params.len() == sig.params.len()
                        && esig.params.iter().zip(sig.params.iter()).all(|(a, b)| {
                            self.infer.concrete(a) == self.infer.concrete(b)
                        })
                });
                if dup || (name == "main" && !existing.is_empty()) {
                    self.diags.push(diag(format!("duplicate function `{name}`"), f.name_span));
                    continue;
                }
                let internal = if existing.is_empty() {
                    name.clone()
                } else {
                    format!("{name}__ov{}", existing.len())
                };
                self.fn_display.insert(internal.clone(), name.clone());
                self.sigs.insert(internal.clone(), sig);
                self.overloads
                    .entry(name.clone())
                    .or_default()
                    .push(internal.clone());
                self.default_jobs.push((internal.clone(), f.params.clone()));
                let mut decl = f.clone();
                decl.name = internal;
                self.queue.push_back(decl);
            }
        }

        for imp in &program.impls {
            let mut trait_known = false;
            if imp.trait_name.as_deref() == Some("Copy") {
                self.copy_types.insert(imp.type_name.clone());
            }
            if let Some(tn) = &imp.trait_name {
                if !self.traits.contains(tn) && !is_builtin_trait(tn) {
                    self.diags.push(diag(
                        format!("unknown trait `{tn}`"),
                        imp.trait_span.unwrap_or(imp.span),
                    ));
                } else {
                    trait_known = true;
                }
            }
            // Substitute impl-level generic parameters.
            let mut impl_subst: HashMap<String, Type> = HashMap::new();
            for g in &imp.generics {
                impl_subst.insert(g.name.clone(), self.infer.fresh());
            }
            let target_ty_expr = TypeExpr {
                name: imp.type_name.clone(),
                args: imp.type_args.clone(),
                ret: None,
                span: imp.type_span,
            };
            let target = self.resolve_type_expr(&target_ty_expr, &impl_subst, None);
            if let Some(tn) = &imp.trait_name {
                if trait_known {
                    if !self.trait_impls.insert((target.clone(), tn.clone())) {
                        self.diags.push(
                            diag(
                                format!(
                                    "conflicting trait implementation: `impl {tn} for {}` is already defined",
                                    imp.type_name
                                ),
                                imp.trait_span.unwrap_or(imp.span),
                            )
                            .with_help("keep only one impl block for this trait and type"),
                        );
                    } else {
                        self.validate_trait_impl(
                            tn,
                            &imp.type_name,
                            &target,
                            &imp.methods,
                            imp.trait_span.unwrap_or(imp.span),
                        );
                    }
                }
            }
            // Determine whether this impl or any of its methods is generic.
            let generic_impl = !imp.generics.is_empty()
                || imp.methods.iter().any(|m| !m.generics.is_empty())
                || imp
                    .type_args
                    .iter()
                    .any(|te| imp.generics.iter().any(|g| te.name == g.name));

            for m in &imp.methods {
                if generic_impl || !m.generics.is_empty() {
                    // Register as a generic method template.
                    let mut combined_generics = imp.generics.clone();
                    for g in &m.generics {
                        if !combined_generics.iter().any(|x| x.name == g.name) {
                            combined_generics.push(g.clone());
                        }
                    }
                    let mut decl = m.clone();
                    decl.generics = combined_generics;
                    let template_name = format!("{}::{}", imp.type_name, m.name);
                    // Avoid duplicate template registration.
                    if !self.generic_fns.contains_key(&template_name) {
                        self.generic_fns.insert(template_name.clone(), decl);
                    }
                    self.generic_methods
                        .insert((imp.type_name.clone(), m.name.clone()), template_name);
                    continue;
                }
                let base_synthetic = format!("{}::{}", imp.type_name, m.name);
                let existing = self
                    .methods
                    .get(&(target.clone(), m.name.clone()))
                    .cloned()
                    .unwrap_or_default();
                let mut decl = m.clone();
                decl.name = base_synthetic.clone();
                decl.generics.clear();
                let sig = self.signature_of(&decl, Some(target.clone()));
                let dup = existing.iter().any(|internal| {
                    let esig = &self.sigs[internal];
                    esig.params.len() == sig.params.len()
                        && esig.params.iter().zip(sig.params.iter()).all(|(a, b)| {
                            self.infer.concrete(a) == self.infer.concrete(b)
                        })
                });
                if dup || (imp.trait_name.is_some() && !existing.is_empty()) {
                    self.diags.push(diag(
                        format!("duplicate method `{}` on `{}`", m.name, imp.type_name),
                        m.name_span,
                    ));
                    continue;
                }
                let synthetic = if existing.is_empty() {
                    base_synthetic.clone()
                } else {
                    format!("{base_synthetic}__ov{}", existing.len())
                };
                decl.name = synthetic.clone();
                self.fn_display.insert(synthetic.clone(), base_synthetic);
                self.fn_self.insert(synthetic.clone(), target.clone());
                self.sigs.insert(synthetic.clone(), sig);
                self.methods
                    .entry((target.clone(), m.name.clone()))
                    .or_default()
                    .push(synthetic.clone());
                self.default_jobs.push((synthetic.clone(), m.params.clone()));
                self.queue.push_back(decl);
            }
        }

        self.check_defaults();

        match self
            .overloads
            .get("main")
            .and_then(|list| list.first())
            .and_then(|internal| self.sigs.get(internal))
        {
            None => self.diags.push(Diagnostic::new("type", "missing `main` function", None)),
            Some(sig) => {
                let span = program
                    .items
                    .iter()
                    .find(|f| f.name == "main")
                    .map(|f| f.name_span)
                    .unwrap_or_default();
                if !sig.params.is_empty() {
                    self.diags.push(diag("`main` must not take parameters", span));
                }
                if sig.ret != Type::Unit {
                    self.diags.push(diag(
                        format!("`main` must return `Unit`, found `{}`", sig.ret),
                        span,
                    ));
                }
            }
        }

        while let Some(decl) = self.queue.pop_front() {
            let typed = self.check_fn(&decl);
            self.fns.push(typed);
        }

        let used = {
            let mut fin = Finalizer { infer: &self.infer, used: Vec::new() };
            for f in &mut self.fns {
                fin.finalize_fn(f);
            }
            fin.used
        };
        self.ensure_referenced(&used);
        let infer = &self.infer;
        for s in self.instantiated_structs.values_mut() {
            for field in &mut s.fields {
                field.ty = infer.concrete(&field.ty);
            }
        }
        for e in self.instantiated_enums.values_mut() {
            for v in &mut e.variants {
                for field in &mut v.fields {
                    *field = infer.concrete(field);
                }
            }
        }
    }

    /// Add the built-in generic enums `Option<T>` and `Result<T, E>` unless a
    /// program declares an enum with the same name.
    fn add_builtin_enums(&mut self) {
        for decl in [
            builtin_enum_decl("Option", &["T"], &[("Some", &["T"]), ("None", &[])]),
            builtin_enum_decl(
                "Result",
                &["T", "E"],
                &[("Ok", &["T"]), ("Err", &["E"])],
            ),
        ] {
            self.enums_src.entry(decl.name.clone()).or_insert(decl);
        }
    }

    fn validate_generic_bounds(&mut self, program: &Program) {
        let check = |generics: &[GenericParam], diags: &mut Vec<Diagnostic>| {
            for g in generics {
                for b in &g.bounds {
                    if !self.traits.contains(b) && !is_builtin_trait(b) {
                        diags.push(
                            diag(
                                format!("unknown trait `{b}` in bound for `{}`", g.name),
                                g.span,
                            )
                            .with_help("define the trait or remove the bound"),
                        );
                    }
                }
            }
        };
        for f in &program.items {
            check(&f.generics, &mut self.diags);
        }
        for s in &program.structs {
            check(&s.generics, &mut self.diags);
        }
        for e in &program.enums {
            check(&e.generics, &mut self.diags);
        }
        for imp in &program.impls {
            check(&imp.generics, &mut self.diags);
            for m in &imp.methods {
                check(&m.generics, &mut self.diags);
            }
        }
    }

    /// Validate `impl Trait for Type`: method names, parameter and return
    /// types must match the trait declaration, and no declared method may be
    /// missing.
    fn validate_trait_impl(
        &mut self,
        trait_name: &str,
        type_name: &str,
        target: &Type,
        methods: &[FnDecl],
        span: Span,
    ) {
        if is_builtin_trait(trait_name) {
            let expected = match trait_name {
                "Add" => "add",
                "Sub" => "sub",
                "Mul" => "mul",
                "Div" => "div",
                "Rem" => "rem",
                "Eq" => "eq",
                "Ord" => "lt",
                _ => return,
            };
            let mut found = false;
            for m in methods {
                if m.name == expected {
                    found = true;
                    if m.params.len() != 2 {
                        self.diags.push(
                            diag(
                                format!(
                                    "method `{expected}` in `impl {trait_name} for {type_name}` must take `self` and one argument"
                                ),
                                m.name_span,
                            ),
                        );
                    }
                    let want = if matches!(trait_name, "Eq" | "Ord") {
                        Type::Bool
                    } else {
                        target.clone()
                    };
                    let got = match &m.ret {
                        Some(te) => {
                            self.resolve_type_expr(te, &HashMap::new(), Some(target.clone()))
                        }
                        None => Type::Unit,
                    };
                    if self.infer.concrete(&got) != self.infer.concrete(&want) {
                        self.diags.push(
                            diag(
                                format!(
                                    "method `{expected}` in `impl {trait_name} for {type_name}` must return `{}`",
                                    self.infer.concrete(&want)
                                ),
                                m.ret.as_ref().map(|r| r.span).unwrap_or(m.name_span),
                            )
                            .with_help(format!("return `{}`", self.infer.concrete(&want))),
                        );
                    }
                }
            }
            if !found {
                self.diags.push(
                    diag(
                        format!("missing method `{expected}` in `impl {trait_name} for {type_name}`"),
                        span,
                    )
                    .with_help(format!("add `fn {expected}(self, other: Self) -> ...`")),
                );
            }
            return;
        }
        let Some(decl) = self.trait_decls.get(trait_name).cloned() else {
            return;
        };
        for tm in &decl.methods {
            if !methods.iter().any(|m| m.name == tm.name) {
                self.diags.push(
                    diag(
                        format!("missing method `{}` in `impl {trait_name} for {type_name}`", tm.name),
                        span,
                    )
                    .with_help(format!("add `fn {}` inside the impl block", tm.name)),
                );
            }
        }
        let mut mismatches: Vec<(Span, String)> = Vec::new();
        for m in methods {
            let Some(tm) = decl.methods.iter().find(|t| t.name == m.name) else {
                self.diags.push(
                    diag(
                        format!("method `{}` is not declared in trait `{trait_name}`", m.name),
                        m.name_span,
                    )
                    .with_help("remove the method or declare it in the trait"),
                );
                continue;
            };
            let exp_params: Vec<Type> = tm
                .params
                .iter()
                .map(|p| self.resolve_type_expr(&p.ty, &HashMap::new(), Some(target.clone())))
                .collect();
            let exp_ret = match &tm.ret {
                Some(te) => self.resolve_type_expr(te, &HashMap::new(), Some(target.clone())),
                None => Type::Unit,
            };
            let got_params: Vec<Type> = m
                .params
                .iter()
                .map(|p| self.resolve_type_expr(&p.ty, &HashMap::new(), Some(target.clone())))
                .collect();
            let got_ret = match &m.ret {
                Some(te) => self.resolve_type_expr(te, &HashMap::new(), Some(target.clone())),
                None => Type::Unit,
            };
            let same = exp_params.len() == got_params.len()
                && exp_params
                    .iter()
                    .zip(got_params.iter())
                    .all(|(a, b)| self.infer.concrete(a) == self.infer.concrete(b))
                && self.infer.concrete(&exp_ret) == self.infer.concrete(&got_ret);
            if !same {
                let fmt_sig = |ps: &[Type], r: &Type, infer: &Infer| {
                    let names: Vec<String> =
                        ps.iter().map(|p| infer.concrete(p).name()).collect();
                    format!("({}) -> {}", names.join(", "), infer.concrete(r).name())
                };
                let expected = fmt_sig(&exp_params, &exp_ret, &self.infer);
                let found = fmt_sig(&got_params, &got_ret, &self.infer);
                mismatches.push((
                    m.span,
                    format!(
                        "method `{}` does not match trait `{trait_name}`: expected `{expected}`, found `{found}`",
                        m.name
                    ),
                ));
            }
        }
        for (span, message) in mismatches {
            self.diags.push(
                diag(message, span).with_help("change the method signature to match the trait"),
            );
        }
    }

    fn signature_of(&mut self, f: &FnDecl, self_ty: Option<Type>) -> FnSig {
        let mut params = Vec::new();
        let mut seen = HashSet::new();
        for p in &f.params {
            if !seen.insert(p.name.as_str()) {
                self.diags.push(diag(
                    format!("duplicate parameter `{}` in function `{}`", p.name, f.name),
                    p.span,
                ));
            }
            params.push(self.resolve_type_expr(&p.ty, &HashMap::new(), self_ty.clone()));
        }
        let ret = match &f.ret {
            Some(te) => self.resolve_type_expr(te, &HashMap::new(), self_ty),
            None => Type::Unit,
        };
        FnSig { params, ret }
    }

    // ----- types, structs and enums -----------------------------------------

    fn resolve_type_expr(
        &mut self,
        te: &TypeExpr,
        subst: &HashMap<String, Type>,
        self_ty: Option<Type>,
    ) -> Type {
        if te.args.is_empty() {
            if let Some(t) = subst.get(&te.name) {
                return t.clone();
            }
        }
        match te.name.as_str() {
            "Tuple" => {
                if te.args.is_empty() {
                    Type::Unit
                } else {
                    Type::Tuple(
                        te.args
                            .iter()
                            .map(|a| self.resolve_type_expr(a, subst, self_ty.clone()))
                            .collect(),
                    )
                }
            }
            "Array" => {
                if te.args.len() == 1 {
                    let elem = self.resolve_type_expr(&te.args[0], subst, self_ty);
                    Type::Array(Box::new(elem))
                } else {
                    self.diags.push(diag("`Array` expects 1 type argument", te.span));
                    Type::Array(Box::new(Type::Unit))
                }
            }
            "Fn" => {
                let params = te
                    .args
                    .iter()
                    .map(|a| self.resolve_type_expr(a, subst, self_ty.clone()))
                    .collect();
                let ret = match &te.ret {
                    Some(r) => self.resolve_type_expr(r, subst, self_ty),
                    None => Type::Unit,
                };
                Type::Fn { params, ret: Box::new(ret) }
            }
            "Channel" | "Task" => {
                let is_channel = te.name == "Channel";
                if te.args.len() == 1 {
                    let elem = self.resolve_type_expr(&te.args[0], subst, self_ty);
                    if is_channel {
                        Type::Channel(Box::new(elem))
                    } else {
                        Type::Task(Box::new(elem))
                    }
                } else {
                    self.diags.push(diag(
                        format!("`{}` expects 1 type argument", te.name),
                        te.span,
                    ));
                    if is_channel {
                        Type::Channel(Box::new(Type::Unit))
                    } else {
                        Type::Task(Box::new(Type::Unit))
                    }
                }
            }
            "Self" => match self_ty {
                Some(t) => t,
                None => {
                    self.diags.push(diag("unknown type `Self`", te.span));
                    Type::Unit
                }
            },
            name => {
                if let Some(t) = Type::from_name(name) {
                    return t;
                }
                if self.structs_src.contains_key(name) {
                    let args = te
                        .args
                        .iter()
                        .map(|a| self.resolve_type_expr(a, subst, self_ty.clone()))
                        .collect();
                    return self.ensure_struct(name, args, te.span);
                }
                if self.enums_src.contains_key(name) {
                    let args = te
                        .args
                        .iter()
                        .map(|a| self.resolve_type_expr(a, subst, self_ty.clone()))
                        .collect();
                    return self.ensure_enum(name, args, te.span);
                }
                self.diags.push(diag(format!("unknown type `{name}`"), te.span));
                Type::Unit
            }
        }
    }

    fn ensure_struct(&mut self, name: &str, args: Vec<Type>, span: Span) -> Type {
        let Some(decl) = self.structs_src.get(name).cloned() else {
            self.diags.push(diag(format!("unknown type `{name}`"), span));
            return Type::Unit;
        };
        if decl.generics.len() != args.len() {
            self.diags.push(diag(
                format!(
                    "struct `{name}` expects {} type argument{}, found {}",
                    decl.generics.len(),
                    if decl.generics.len() == 1 { "" } else { "s" },
                    args.len()
                ),
                span,
            ));
            return Type::Struct(name.to_string(), args);
        }
        let ty = Type::Struct(name.to_string(), args.clone());
        // Never register a generic instantiation whose arguments are still
        // inference variables: the mangled name would wrongly treat them as
        // `Int`. The finalization pass instantiates all concrete uses.
        if args.iter().any(has_type_var) {
            return ty;
        }
        let mname = ty.mangled_name();
        if self.instantiated_structs.contains_key(&mname) {
            return ty;
        }
        if !self.visiting.insert(mname.clone()) {
            self.diags.push(diag(
                format!("recursive struct `{name}` is not supported"),
                span,
            ));
            return ty;
        }
        let subst: HashMap<String, Type> = decl
            .generics
            .iter()
            .map(|g| g.name.clone())
            .zip(args.iter().cloned())
            .collect();
        let mut fields = Vec::new();
        for f in &decl.fields {
            let fty = self.resolve_type_expr(&f.ty, &subst, None);
            fields.push(TypedField { name: f.name.clone(), ty: fty });
        }
        self.visiting.remove(&mname);
        self.instantiated_structs
            .insert(mname.clone(), TypedStruct { name: mname, fields });
        ty
    }

    fn ensure_enum(&mut self, name: &str, args: Vec<Type>, span: Span) -> Type {
        let Some(decl) = self.enums_src.get(name).cloned() else {
            self.diags.push(diag(format!("unknown type `{name}`"), span));
            return Type::Unit;
        };
        if decl.generics.len() != args.len() {
            self.diags.push(diag(
                format!(
                    "enum `{name}` expects {} type argument{}, found {}",
                    decl.generics.len(),
                    if decl.generics.len() == 1 { "" } else { "s" },
                    args.len()
                ),
                span,
            ));
            return Type::Enum(name.to_string(), args);
        }
        let ty = Type::Enum(name.to_string(), args.clone());
        if args.iter().any(has_type_var) {
            return ty;
        }
        let mname = ty.mangled_name();
        if self.instantiated_enums.contains_key(&mname) {
            return ty;
        }
        if !self.visiting.insert(mname.clone()) {
            self.diags.push(diag(
                format!("recursive enum `{name}` is not supported"),
                span,
            ));
            return ty;
        }
        let subst: HashMap<String, Type> = decl
            .generics
            .iter()
            .map(|g| g.name.clone())
            .zip(args.iter().cloned())
            .collect();
        let mut variants = Vec::new();
        for v in &decl.variants {
            let mut fields = Vec::new();
            for ft in &v.fields {
                fields.push(self.resolve_type_expr(ft, &subst, None));
            }
            variants.push(TypedVariant { name: v.name.clone(), fields });
        }
        self.visiting.remove(&mname);
        self.instantiated_enums
            .insert(mname.clone(), TypedEnum { name: mname, variants });
        ty
    }

    // ----- generic function instantiation -----------------------------------

    fn register_concrete(&mut self, decl: FnDecl, self_ty: Option<Type>) {
        let sig = self.signature_of(&decl, self_ty.clone());
        if let Some(t) = &self_ty {
            self.fn_self.insert(decl.name.clone(), t.clone());
        }
        self.sigs.insert(decl.name.clone(), sig);
        self.queue.push_back(decl);
    }

    fn instantiate_generic(
        &mut self,
        template: &FnDecl,
        args: &[TypedExpr],
        explicit: &[TypeExpr],
        check_arity: bool,
        self_ty: Option<Type>,
        span: Span,
    ) -> (String, Vec<Type>, Type) {
        let mut subst: HashMap<String, Type> = HashMap::new();
        let mut vars: Vec<(String, Type)> = Vec::new();
        if !explicit.is_empty() && explicit.len() != template.generics.len() {
            self.diags.push(diag(
                format!(
                    "generic function `{}` expects {} type argument{}, found {}",
                    template.name,
                    template.generics.len(),
                    if template.generics.len() == 1 { "" } else { "s" },
                    explicit.len()
                ),
                span,
            ));
        }
        for (i, g) in template.generics.iter().enumerate() {
            if let Some(te) = explicit.get(i) {
                let ty = self.resolve_type_expr(te, &HashMap::new(), self.current_self.clone());
                subst.insert(g.name.clone(), ty.clone());
                vars.push((g.name.clone(), ty));
            } else {
                let v = self.infer.fresh();
                subst.insert(g.name.clone(), v.clone());
                vars.push((g.name.clone(), v));
            }
        }
        for te in explicit.iter().skip(template.generics.len()) {
            let _ = self.resolve_type_expr(te, &HashMap::new(), self.current_self.clone());
        }
        let mut param_tys = Vec::new();
        for p in &template.params {
            param_tys.push(self.resolve_type_expr(&p.ty, &subst, self_ty.clone()));
        }
        let ret_ty = match &template.ret {
            Some(te) => self.resolve_type_expr(te, &subst, self_ty.clone()),
            None => Type::Unit,
        };
        if check_arity && args.len() != param_tys.len() {
            self.diags.push(diag(
                format!(
                    "function `{}` expects {} argument{}, found {}",
                    template.name,
                    param_tys.len(),
                    if param_tys.len() == 1 { "" } else { "s" },
                    args.len()
                ),
                span,
            ));
        }
        for (i, (arg, param)) in args.iter().zip(param_tys.iter()).enumerate() {
            let found = arg.ty.clone();
            if !self.infer.unify(param, &found) {
                self.diags.push(diag(
                    format!(
                        "mismatched types in argument {} of `{}`: expected `{}`, found `{}`",
                        i + 1,
                        template.name,
                        self.infer.concrete(param),
                        self.infer.concrete(&found)
                    ),
                    arg.span,
                ));
            }
        }
        let concrete_args: Vec<Type> =
            vars.iter().map(|(_, v)| self.infer.concrete(v)).collect();
        let ret = self.infer.concrete(&ret_ty);
        let map: HashMap<String, Type> = vars
            .iter()
            .map(|(n, _)| n.clone())
            .zip(concrete_args.iter().cloned())
            .collect();
        // Enforce trait bounds on the concrete type arguments.
        for g in &template.generics {
            let Some(ty) = map.get(&g.name) else { continue };
            let ty = self.infer.concrete(ty);
            for bound in &g.bounds {
                let known = *bound == "Add"
                    || *bound == "Sub"
                    || *bound == "Mul"
                    || *bound == "Div"
                    || *bound == "Rem"
                    || *bound == "Eq"
                    || *bound == "Ord"
                    || self.trait_decls.contains_key(bound);
                if known && !self.trait_impls.contains(&(ty.clone(), bound.clone())) {
                    self.diags.push(
                        diag(
                            format!(
                                "type `{}` does not implement trait `{bound}` (required by bound `{}: {bound}`)",
                                ty.name(),
                                g.name
                            ),
                            span,
                        )
                        .with_help(format!("implement `impl {bound} for {}`", ty.name())),
                    );
                }
            }
        }
        let mut name = template.name.clone();
        for a in &concrete_args {
            name.push_str("__");
            name.push_str(&a.mangled_name());
        }
        if !self.sigs.contains_key(&name) {
            let mut decl = template.clone();
            decl.name = name.clone();
            decl.generics.clear();
            for p in &mut decl.params {
                p.ty = subst_type_expr(&p.ty, &map);
            }
            if let Some(r) = &mut decl.ret {
                *r = subst_type_expr(r, &map);
            }
            decl.body = subst_block(&decl.body, &map);
            self.register_concrete(decl, self_ty.clone());
        }
        (name, param_tys, ret)
    }

    /// Find the enum and variant for a (possibly qualified) variant name.
    fn find_variant(&self, name: &str) -> Option<(String, String)> {
        if let Some((e, v)) = name.rsplit_once("::") {
            let decl = self.enums_src.get(e)?;
            if decl.variants.iter().any(|x| x.name == v) {
                return Some((e.to_string(), v.to_string()));
            }
            return None;
        }
        let mut found: Option<(String, String)> = None;
        for decl in self.enums_src.values() {
            if !decl.variants.iter().any(|x| x.name == name) {
                continue;
            }
            let is_builtin = decl.name == "Option" || decl.name == "Result";
            match &found {
                None => found = Some((decl.name.clone(), name.to_string())),
                Some((existing, _)) => {
                    let existing_builtin = existing == "Option" || existing == "Result";
                    // Prefer a user enum over the built-in Option/Result.
                    if existing_builtin && !is_builtin {
                        found = Some((decl.name.clone(), name.to_string()));
                    }
                }
            }
        }
        found
    }

    fn construct_variant(
        &mut self,
        enum_name: &str,
        variant: &str,
        args: Vec<TypedExpr>,
        span: Span,
    ) -> TypedExpr {
        let decl = self.enums_src.get(enum_name).cloned().unwrap();
        let mut subst: HashMap<String, Type> = HashMap::new();
        let mut vars: Vec<(String, Type)> = Vec::new();
        for g in &decl.generics {
            let v = self.infer.fresh();
            subst.insert(g.name.clone(), v.clone());
            vars.push((g.name.clone(), v));
        }
        let vdecl = decl.variants.iter().find(|v| v.name == variant).cloned().unwrap();
        let field_tys: Vec<Type> = vdecl
            .fields
            .iter()
            .map(|ft| self.resolve_type_expr(ft, &subst, None))
            .collect();
        if args.len() != field_tys.len() {
            self.diags.push(diag(
                format!(
                    "enum variant `{enum_name}::{variant}` expects {} argument{}, found {}",
                    field_tys.len(),
                    if field_tys.len() == 1 { "" } else { "s" },
                    args.len()
                ),
                span,
            ));
        }
        for (i, (arg, expected)) in args.iter().zip(field_tys.iter()).enumerate() {
            let found = arg.ty.clone();
            if !self.infer.unify(expected, &found) {
                self.diags.push(diag(
                    format!(
                        "mismatched types in argument {} of `{enum_name}::{variant}`: expected `{}`, found `{}`",
                        i + 1,
                        self.infer.concrete(expected),
                        self.infer.concrete(&found)
                    ),
                    arg.span,
                ));
            }
        }
        let enum_ty = Type::Enum(
            enum_name.to_string(),
            vars.iter().map(|(_, v)| v.clone()).collect(),
        );
        TypedExpr {
            kind: TypedExprKind::EnumLit {
                // Rewritten to the concrete mangled name during finalization.
                enum_name: enum_name.to_string(),
                variant: variant.to_string(),
                fields: args,
            },
            ty: enum_ty,
            span,
        }
    }

    // ----- function bodies --------------------------------------------------

    fn fresh_id(&mut self) -> LocalId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn lookup(&self, name: &str) -> Option<LocalInfo> {
        self.scopes.iter().rev().find_map(|scope| scope.get(name)).cloned()
    }

    fn typed(&self, kind: TypedExprKind, ty: Type, span: Span) -> TypedExpr {
        TypedExpr { kind, ty, span }
    }

    fn poison(&self, span: Span) -> TypedExpr {
        TypedExpr {
            kind: TypedExprKind::Local { id: u32::MAX, name: String::new() },
            ty: Type::Unit,
            span,
        }
    }

    /// Record that a local is used inside every enclosing closure frame that
    /// does not already capture it.
    fn note_use(&mut self, info: &LocalInfo) {
        for frame in self.frames.iter_mut().skip(info.frame_depth) {
            if frame.seen.insert(info.id) {
                frame.captures.push(TypedCapture {
                    id: info.id,
                    name: info.name.clone(),
                    ty: info.ty.clone(),
                });
            }
        }
    }

    fn display_fn(&self, internal: &str) -> String {
        self.fn_display
            .get(internal)
            .cloned()
            .unwrap_or_else(|| internal.to_string())
    }

    fn default_count(&self, internal: &str) -> usize {
        self.defaults
            .get(internal)
            .map(|v| v.iter().filter(|d| d.is_some()).count())
            .unwrap_or(0)
    }

    fn min_args(&self, internal: &str, params_len: usize) -> usize {
        params_len.saturating_sub(self.default_count(internal))
    }

    fn expand_defaults(&self, internal: &str, args: &mut Vec<TypedExpr>) {
        if let Some(defs) = self.defaults.get(internal) {
            let mut i = args.len();
            while i < defs.len() {
                if let Some(d) = &defs[i] {
                    args.push(d.clone());
                }
                i += 1;
            }
        }
    }

    /// Type-check default parameter values after all signatures and methods are
    /// registered. Defaults are checked in an empty scope: they cannot see
    /// caller locals or earlier parameters.
    fn check_defaults(&mut self) {
        let jobs = self.default_jobs.clone();
        for (internal, params) in jobs {
            let mut seen_default = false;
            for (i, p) in params.iter().enumerate() {
                match &p.default {
                    Some(expr) => {
                        seen_default = true;
                        let Some(sig) = self.sigs.get(&internal).cloned() else { continue };
                        let Some(expected) = sig.params.get(i).cloned() else { continue };
                        let saved_scopes = std::mem::take(&mut self.scopes);
                        let saved_frames = std::mem::take(&mut self.frames);
                        let saved_loop = self.loop_depth;
                        let saved_ret = std::mem::replace(&mut self.ret_ty, Type::Unit);
                        let saved_self = self.current_self.take();
                        let saved_next = self.next_id;
                        self.scopes = vec![HashMap::new()];
                        self.loop_depth = 0;
                        self.next_id = 1_000_000;
                        self.current_self = self.fn_self.get(&internal).cloned();
                        let typed = self.check_expr(expr);
                        if !self.infer.unify(&expected, &typed.ty) {
                            self.diags.push(diag(
                                format!(
                                    "mismatched types in default value for parameter `{}`: expected `{}`, found `{}`",
                                    p.name,
                                    self.infer.concrete(&expected),
                                    self.infer.concrete(&typed.ty)
                                ),
                                expr.span,
                            ));
                        }
                        let entry = self
                            .defaults
                            .entry(internal.clone())
                            .or_insert_with(|| vec![None; params.len()]);
                        if entry.len() < params.len() {
                            entry.resize(params.len(), None);
                        }
                        entry[i] = Some(typed);
                        self.scopes = saved_scopes;
                        self.frames = saved_frames;
                        self.loop_depth = saved_loop;
                        self.ret_ty = saved_ret;
                        self.current_self = saved_self;
                        self.next_id = saved_next;
                    }
                    None => {
                        if seen_default {
                            self.diags.push(diag(
                                format!(
                                    "parameter `{}` without a default value follows a parameter with a default value",
                                    p.name
                                ),
                                p.span,
                            ));
                        }
                    }
                }
            }
        }
    }

    fn check_fn(&mut self, f: &FnDecl) -> TypedFn {
        let sig = self
            .sigs
            .get(&f.name)
            .cloned()
            .unwrap_or(FnSig { params: Vec::new(), ret: Type::Unit });
        self.scopes = vec![HashMap::new()];
        self.next_id = 0;
        self.ret_ty = sig.ret.clone();
        self.current_self = self.fn_self.get(&f.name).cloned();
        self.frames.clear();
        self.loop_depth = 0;

        let mut params = Vec::new();
        for (p, pty) in f.params.iter().zip(sig.params.iter()) {
            let id = self.fresh_id();
            self.scopes[0].insert(
                p.name.clone(),
                LocalInfo {
                    id,
                    name: p.name.clone(),
                    ty: pty.clone(),
                    mutable: false,
                    frame_depth: 0,
                },
            );
            params.push(TypedParam { id, name: p.name.clone(), ty: pty.clone(), span: p.span });
        }

        let body = self.check_block(&f.body);
        let ret_concrete = self.infer.concrete(&self.ret_ty);
        if ret_concrete != Type::Unit && !block_returns(&f.body) {
            self.diags.push(diag(
                format!(
                    "function `{}` with return type `{}` may finish without returning a value",
                    self.display_fn(&f.name), ret_concrete
                ),
                f.span,
            ));
        }
        TypedFn { name: f.name.clone(), span: f.span, params, ret: sig.ret, body }
    }

    fn check_block(&mut self, block: &Block) -> TypedBlock {
        self.scopes.push(HashMap::new());
        let stmts = block.stmts.iter().map(|s| self.check_stmt(s)).collect();
        self.scopes.pop();
        TypedBlock { stmts, span: block.span }
    }

    fn check_stmt(&mut self, stmt: &Stmt) -> TypedStmt {
        match stmt {
            Stmt::LetTuple { mutable, names, name_spans: _, ty, value, span } => {
                let value = self.check_expr(value);
                let value_ty = value.ty.clone();
                let mut binding_ty = value_ty.clone();
                if let Some(te) = ty {
                    let before = self.diags.len();
                    let declared =
                        self.resolve_type_expr(te, &HashMap::new(), self.current_self.clone());
                    if self.diags.len() == before {
                        if !self.infer.unify(&declared, &value_ty) {
                            self.diags.push(diag(
                                format!(
                                    "mismatched types in tuple let: expected `{}`, found `{}`",
                                    self.infer.concrete(&declared),
                                    self.infer.concrete(&value_ty)
                                ),
                                *span,
                            ));
                        }
                        binding_ty = declared;
                    }
                }
                let resolved = self.infer.resolve(&binding_ty);
                let elem_tys = match resolved {
                    Type::Tuple(t) if t.len() == names.len() => t,
                    Type::Tuple(t) => {
                        self.diags.push(diag(
                            format!(
                                "tuple let expects {} binding{}, found {}",
                                t.len(),
                                if t.len() == 1 { "" } else { "s" },
                                names.len()
                            ),
                            *span,
                        ));
                        vec![Type::Unit; names.len()]
                    }
                    Type::Unit if names.is_empty() => Vec::new(),
                    _ => {
                        self.diags.push(diag(
                            format!(
                                "expected tuple type in let, found `{}`",
                                self.infer.concrete(&binding_ty)
                            ),
                            *span,
                        ));
                        vec![Type::Unit; names.len()]
                    }
                };
                let mut ids = Vec::new();
                for (i, name) in names.iter().enumerate() {
                    let id = self.fresh_id();
                    let bt = elem_tys.get(i).cloned().unwrap_or(Type::Unit);
                    self.scopes.last_mut().unwrap().insert(
                        name.clone(),
                        LocalInfo {
                            id,
                            name: name.clone(),
                            ty: bt,
                            mutable: *mutable,
                            frame_depth: self.frames.len(),
                        },
                    );
                    ids.push(id);
                }
                TypedStmt::LetTuple {
                    mutable: *mutable,
                    ids,
                    names: names.clone(),
                    value,
                    span: *span,
                }
            }

            Stmt::Let { mutable, name, ty, value, span, .. } => {
                let value = self.check_expr(value);
                let value_ty = value.ty.clone();
                let mut binding_ty = value_ty.clone();
                if let Some(te) = ty {
                    let before = self.diags.len();
                    let declared =
                        self.resolve_type_expr(te, &HashMap::new(), self.current_self.clone());
                    if self.diags.len() == before {
                        if !self.infer.unify(&declared, &value_ty) {
                            self.diags.push(diag(
                                format!(
                                    "mismatched types in `let {name}`: expected `{}`, found `{}`",
                                    self.infer.concrete(&declared),
                                    self.infer.concrete(&value_ty)
                                ),
                                *span,
                            ));
                        }
                        binding_ty = declared;
                    }
                }
                let id = self.fresh_id();
                self.scopes.last_mut().unwrap().insert(
                    name.clone(),
                    LocalInfo {
                        id,
                        name: name.clone(),
                        ty: binding_ty,
                        mutable: *mutable,
                        frame_depth: self.frames.len(),
                    },
                );
                TypedStmt::Let { id, name: name.clone(), mutable: *mutable, value, span: *span }
            }

            Stmt::Return { value, span } => {
                let value = value.as_ref().map(|v| self.check_expr(v));
                let found = value.as_ref().map(|e| e.ty.clone()).unwrap_or(Type::Unit);
                let expected = self.ret_ty.clone();
                if !self.infer.unify(&expected, &found) {
                    self.diags.push(diag(
                        format!(
                            "mismatched types in return: expected `{}`, found `{}`",
                            self.infer.concrete(&expected),
                            self.infer.concrete(&found)
                        ),
                        *span,
                    ));
                }
                TypedStmt::Return { value, span: *span }
            }

            Stmt::If(if_stmt) => TypedStmt::If(self.check_if(if_stmt)),

            Stmt::While { cond, body, span } => {
                let cond = self.check_expr(cond);
                self.expect_bool(cond.ty.clone(), cond.span, "`while` condition");
                self.loop_depth += 1;
                let body = self.check_block(body);
                self.loop_depth -= 1;
                TypedStmt::While { cond, body, span: *span }
            }

            Stmt::Loop { body, span } => {
                self.loop_depth += 1;
                let body = self.check_block(body);
                self.loop_depth -= 1;
                TypedStmt::Loop { body, span: *span }
            }

            Stmt::For { var, var_span, iter, body, span } => {
                let (typed_iter, var_ty) = match iter {
                    ForIter::Range { start, end } => {
                        let start = self.check_expr(start);
                        let end = self.check_expr(end);
                        if !self.infer.unify(&start.ty, &Type::Int) {
                            self.diags.push(diag(
                                format!(
                                    "`for` range start must be `Int`, found `{}`",
                                    self.infer.concrete(&start.ty)
                                ),
                                start.span,
                            ));
                        }
                        if !self.infer.unify(&end.ty, &Type::Int) {
                            self.diags.push(diag(
                                format!(
                                    "`for` range end must be `Int`, found `{}`",
                                    self.infer.concrete(&end.ty)
                                ),
                                end.span,
                            ));
                        }
                        (TypedForIter::Range { start, end }, Type::Int)
                    }
                    ForIter::Array(array) => {
                        let arr = self.check_expr(array);
                        let elem = match self.infer.resolve(&arr.ty) {
                            Type::Array(e) => *e,
                            Type::Var(_) => {
                                let e = self.infer.fresh();
                                self.infer.unify(&arr.ty, &Type::Array(Box::new(e.clone())));
                                e
                            }
                            _ => {
                                self.diags.push(diag(
                                    format!(
                                        "`for` loop expects an array or range, found `{}`",
                                        self.infer.concrete(&arr.ty)
                                    ),
                                    arr.span,
                                ));
                                Type::Int
                            }
                        };
                        (TypedForIter::Array(arr), elem)
                    }
                };
                let id = self.fresh_id();
                self.scopes.push(HashMap::new());
                self.scopes.last_mut().unwrap().insert(
                    var.clone(),
                    LocalInfo {
                        id,
                        name: var.clone(),
                        ty: var_ty,
                        mutable: false,
                        frame_depth: self.frames.len(),
                    },
                );
                let _ = var_span;
                self.loop_depth += 1;
                let body = self.check_block(body);
                self.loop_depth -= 1;
                self.scopes.pop();
                TypedStmt::For { id, name: var.clone(), iter: typed_iter, body, span: *span }
            }

            Stmt::Break { span } => {
                if self.loop_depth == 0 {
                    self.diags.push(diag("`break` is only allowed inside a loop", *span));
                }
                TypedStmt::Break { span: *span }
            }

            Stmt::Continue { span } => {
                if self.loop_depth == 0 {
                    self.diags
                        .push(diag("`continue` is only allowed inside a loop", *span));
                }
                TypedStmt::Continue { span: *span }
            }

            Stmt::Match { scrutinee, arms, span } => {
                let scrutinee = self.check_expr(scrutinee);
                let scrut_ty = scrutinee.ty.clone();
                let mut typed_arms = Vec::new();
                for arm in arms {
                    self.scopes.push(HashMap::new());
                    let pattern = self.check_pattern(&arm.pattern, &scrut_ty);
                    let body = self.check_block(&arm.body);
                    self.scopes.pop();
                    typed_arms.push(TypedMatchArm { pattern, body, span: arm.span });
                }
                self.warn_match_exhaustiveness(&scrut_ty, &typed_arms, *span);
                TypedStmt::Match { scrutinee, arms: typed_arms, span: *span }
            }

            Stmt::Assign { target, value, span } => {
                let value = self.check_expr(value);
                self.check_assign(target, value, *span)
            }

            Stmt::Expr(expr) => TypedStmt::Expr(self.check_expr(expr)),
        }
    }

    /// Warn when a `match` on an enum does not cover every variant and has no
    /// wildcard or binding arm. This is a warning, not an error: old programs
    /// with a partial `match` still compile.
    fn warn_match_exhaustiveness(
        &mut self,
        scrut_ty: &Type,
        arms: &[TypedMatchArm],
        span: Span,
    ) {
        let concrete = self.infer.concrete(scrut_ty);
        let Type::Enum(enum_name, _) = concrete else { return };
        let Some(decl) = self.enums_src.get(&enum_name) else { return };
        let mut covered: HashSet<String> = HashSet::new();
        let mut catch_all = false;
        for arm in arms {
            if catch_all {
                self.warnings.push(
                    diag(
                        "unreachable match arm: an earlier arm already covers every value",
                        arm.span,
                    )
                    .with_help("remove this arm or move it before the earlier catch-all arm"),
                );
                continue;
            }
            match &arm.pattern.kind {
                TypedPatternKind::Wildcard | TypedPatternKind::Binding { .. } => {
                    catch_all = true;
                }
                TypedPatternKind::Variant { variant, .. } => {
                    let irrefutable = pattern_is_irrefutable(&arm.pattern);
                    if irrefutable && covered.contains(variant) {
                        self.warnings.push(
                            diag(
                                format!(
                                    "unreachable match arm: `{enum_name}::{variant}` is already covered"
                                ),
                                arm.span,
                            )
                            .with_help("remove this duplicate arm"),
                        );
                    }
                    if irrefutable {
                        covered.insert(variant.clone());
                    }
                }
                TypedPatternKind::Tuple(_) => {
                    if pattern_is_irrefutable(&arm.pattern) {
                        catch_all = true;
                    }
                }
            }
        }
        if catch_all {
            return;
        }
        let missing: Vec<String> = decl
            .variants
            .iter()
            .filter(|v| !covered.contains(&v.name))
            .map(|v| format!("`{enum_name}::{}`", v.name))
            .collect();
        if !missing.is_empty() {
            self.diags.push(
                diag(
                    format!("non-exhaustive `match`: missing {}", missing.join(", ")),
                    span,
                )
                .with_help("add the missing arms or a `_ => { }` arm"),
            );
        }
    }

    fn expect_bool(&mut self, ty: Type, span: Span, what: &str) {
        if !self.infer.unify(&ty, &Type::Bool) {
            self.diags.push(diag(
                format!("{what} must be `Bool`, found `{}`", self.infer.concrete(&ty)),
                span,
            ));
        }
    }

    fn check_if(&mut self, if_stmt: &IfStmt) -> TypedIf {
        let cond = self.check_expr(&if_stmt.cond);
        self.expect_bool(cond.ty.clone(), cond.span, "`if` condition");
        let then_block = self.check_block(&if_stmt.then_block);
        let else_branch = if_stmt.else_branch.as_ref().map(|branch| match branch {
            ElseBranch::Block(block) => TypedElse::Block(self.check_block(block)),
            ElseBranch::If(inner) => TypedElse::If(Box::new(self.check_if(inner))),
        });
        TypedIf { cond, then_block, else_branch, span: if_stmt.span }
    }

    fn check_pattern(&mut self, pat: &Pattern, expected: &Type) -> TypedPattern {
        match &pat.kind {
            PatternKind::Wildcard => TypedPattern {
                kind: TypedPatternKind::Wildcard,
                ty: expected.clone(),
                span: pat.span,
            },
            PatternKind::Binding(name) => {
                let id = self.fresh_id();
                self.scopes.last_mut().unwrap().insert(
                    name.clone(),
                    LocalInfo {
                        id,
                        name: name.clone(),
                        ty: expected.clone(),
                        mutable: false,
                        frame_depth: self.frames.len(),
                    },
                );
                TypedPattern {
                    kind: TypedPatternKind::Binding { id, name: name.clone() },
                    ty: expected.clone(),
                    span: pat.span,
                }
            }
            PatternKind::Variant { name, fields } => {
                let Some((enum_name, variant)) = self.find_variant(name) else {
                    self.diags.push(diag(
                        format!("unknown enum variant `{name}`"),
                        pat.span,
                    ));
                    return TypedPattern {
                        kind: TypedPatternKind::Wildcard,
                        ty: expected.clone(),
                        span: pat.span,
                    };
                };
                let decl = self.enums_src.get(&enum_name).cloned().unwrap();
                let mut subst: HashMap<String, Type> = HashMap::new();
                let mut vars = Vec::new();
                for g in &decl.generics {
                    let v = self.infer.fresh();
                    subst.insert(g.name.clone(), v.clone());
                    vars.push(v);
                }
                let vdecl =
                    decl.variants.iter().find(|v| v.name == variant).cloned().unwrap();
                let field_tys: Vec<Type> = vdecl
                    .fields
                    .iter()
                    .map(|ft| self.resolve_type_expr(ft, &subst, None))
                    .collect();
                if fields.len() != field_tys.len() {
                    self.diags.push(diag(
                        format!(
                            "enum variant `{enum_name}::{variant}` expects {} argument{}, found {}",
                            field_tys.len(),
                            if field_tys.len() == 1 { "" } else { "s" },
                            fields.len()
                        ),
                        pat.span,
                    ));
                }
                let found_ty = Type::Enum(enum_name.clone(), vars);
                if !self.infer.unify(expected, &found_ty) {
                    self.diags.push(diag(
                        format!(
                            "mismatched types in match pattern: expected `{}`, found `{}`",
                            self.infer.concrete(expected),
                            self.infer.concrete(&found_ty)
                        ),
                        pat.span,
                    ));
                }
                let typed_fields: Vec<TypedPattern> = fields
                    .iter()
                    .zip(field_tys.iter())
                    .map(|(p, t)| self.check_pattern(p, t))
                    .collect();
                TypedPattern {
                    kind: TypedPatternKind::Variant {
                        enum_name,
                        variant,
                        fields: typed_fields,
                    },
                    ty: found_ty,
                    span: pat.span,
                }
            }

            PatternKind::Tuple(fields) => {
                let resolved = self.infer.resolve(expected);
                let elem_tys = match resolved {
                    Type::Tuple(t) if t.len() == fields.len() => t,
                    Type::Tuple(t) => {
                        self.diags.push(diag(
                            format!(
                                "tuple pattern expects {} element{}, found {}",
                                t.len(),
                                if t.len() == 1 { "" } else { "s" },
                                fields.len()
                            ),
                            pat.span,
                        ));
                        if fields.len() > t.len() {
                            t
                        } else {
                            vec![Type::Unit; fields.len()]
                        }
                    }
                    Type::Var(_) => {
                        let fresh: Vec<Type> = (0..fields.len())
                            .map(|_| self.infer.fresh())
                            .collect();
                        self.infer
                            .unify(expected, &Type::Tuple(fresh.clone()));
                        fresh
                    }
                    _ => {
                        self.diags.push(diag(
                            format!(
                                "expected tuple type in pattern, found `{}`",
                                self.infer.concrete(expected)
                            ),
                            pat.span,
                        ));
                        vec![Type::Unit; fields.len()]
                    }
                };
                let typed_fields: Vec<TypedPattern> = fields
                    .iter()
                    .zip(elem_tys.iter())
                    .map(|(p, t)| self.check_pattern(p, t))
                    .collect();
                let found_ty = Type::Tuple(elem_tys);
                TypedPattern {
                    kind: TypedPatternKind::Tuple(typed_fields),
                    ty: found_ty,
                    span: pat.span,
                }
            }
        }
    }

    fn check_assign(&mut self, target: &Expr, value: TypedExpr, span: Span) -> TypedStmt {
        if let ExprKind::Var { name, .. } = &target.kind {
            let Some(info) = self.lookup(name) else {
                self.diags.push(diag(format!("undefined variable `{name}`"), target.span));
                return TypedStmt::Expr(self.poison(span));
            };
            self.note_use(&info);
            if info.frame_depth < self.frames.len() {
                self.diags
                    .push(diag(format!("cannot assign to captured variable `{name}`"), target.span));
            } else if !info.mutable {
                self.diags.push(
                    diag(
                        format!("cannot assign to immutable variable `{name}`; declare it with `var`"),
                        target.span,
                    )
                    .with_help("change `let` to `var` where the variable is declared"),
                );
            }
            if !self.infer.unify(&info.ty, &value.ty) {
                self.diags.push(diag(
                    format!(
                        "mismatched types in assignment to `{name}`: expected `{}`, found `{}`",
                        self.infer.concrete(&info.ty),
                        self.infer.concrete(&value.ty)
                    ),
                    span,
                ));
            }
            return TypedStmt::Assign {
                target: AssignTarget::Local { id: info.id, name: name.clone() },
                value,
                span,
            };
        }

        let Some(root) = place_root_name_expr(target) else {
            self.diags.push(diag(
                "invalid assignment target: only variables, fields and indices can be assigned",
                target.span,
            ));
            return TypedStmt::Expr(self.poison(span));
        };
        if let Some(info) = self.lookup(&root) {
            self.note_use(&info);
            if info.frame_depth < self.frames.len() {
                self.diags
                    .push(diag(format!("cannot assign to captured variable `{root}`"), target.span));
            } else if !info.mutable {
                self.diags.push(
                    diag(
                        format!("cannot assign to immutable variable `{root}`; declare it with `var`"),
                        target.span,
                    )
                    .with_help("change `let` to `var` where the variable is declared"),
                );
            }
        }

        match &target.kind {
            ExprKind::Field { base, name, name_span } => {
                let base_typed = self.check_expr(base);
                let base_ty = self.infer.resolve(&base_typed.ty);
                let field_ty = match &base_ty {
                    Type::Struct(sname, args) => {
                        self.struct_field_type(sname, args, name, *name_span)
                    }
                    _ => {
                        self.diags.push(diag(
                            format!(
                                "cannot access field `{name}` on type `{}`",
                                self.infer.concrete(&base_typed.ty)
                            ),
                            *name_span,
                        ));
                        None
                    }
                };
                if let Some(fty) = field_ty {
                    if !self.infer.unify(&fty, &value.ty) {
                        self.diags.push(diag(
                            format!(
                                "mismatched types in assignment to `{name}`: expected `{}`, found `{}`",
                                self.infer.concrete(&fty),
                                self.infer.concrete(&value.ty)
                            ),
                            span,
                        ));
                    }
                }
                TypedStmt::Assign {
                    target: AssignTarget::Field { base: Box::new(base_typed), name: name.clone() },
                    value,
                    span,
                }
            }
            ExprKind::Index { base, index } => {
                let base_typed = self.check_expr(base);
                let index_typed = self.check_expr(index);
                let base_ty = self.infer.resolve(&base_typed.ty);
                let element = match &base_ty {
                    Type::Array(e) => Some((**e).clone()),
                    Type::String => {
                        self.diags.push(
                            diag(
                                "cannot assign to a string index: strings are immutable",
                                target.span,
                            )
                            .with_help("build a new string with `std::string` helpers instead"),
                        );
                        None
                    }
                    Type::Var(_) => {
                        let e = self.infer.fresh();
                        self.infer.unify(&base_typed.ty, &Type::Array(Box::new(e.clone())));
                        Some(e)
                    }
                    _ => {
                        self.diags.push(diag(
                            format!(
                                "cannot index type `{}`",
                                self.infer.concrete(&base_typed.ty)
                            ),
                            target.span,
                        ));
                        None
                    }
                };
                if !self.infer.unify(&index_typed.ty, &Type::Int) {
                    self.diags.push(diag(
                        format!(
                            "array index must be `Int`, found `{}`",
                            self.infer.concrete(&index_typed.ty)
                        ),
                        index_typed.span,
                    ));
                }
                if let Some(elem) = element {
                    if !self.infer.unify(&elem, &value.ty) {
                        self.diags.push(diag(
                            format!(
                                "mismatched types in array assignment: expected `{}`, found `{}`",
                                self.infer.concrete(&elem),
                                self.infer.concrete(&value.ty)
                            ),
                            span,
                        ));
                    }
                }
                TypedStmt::Assign {
                    target: AssignTarget::Index {
                        base: Box::new(base_typed),
                        index: Box::new(index_typed),
                    },
                    value,
                    span,
                }
            }
            _ => {
                self.diags.push(diag(
                    "invalid assignment target: only variables, fields and indices can be assigned",
                    target.span,
                ));
                TypedStmt::Expr(self.poison(span))
            }
        }
    }

    fn struct_field_type(
        &mut self,
        sname: &str,
        args: &[Type],
        field: &str,
        span: Span,
    ) -> Option<Type> {
        let Some(decl) = self.structs_src.get(sname).cloned() else {
            self.diags.push(diag(format!("unknown type `{sname}`"), span));
            return None;
        };
        let Some(fdecl) = decl.fields.iter().find(|f| f.name == field).cloned() else {
            self.diags
                .push(diag(format!("no field `{field}` on struct `{sname}`"), span));
            return None;
        };
        let subst: HashMap<String, Type> = decl
            .generics
            .iter()
            .map(|g| g.name.clone())
            .zip(args.iter().cloned())
            .collect();
        Some(self.resolve_type_expr(&fdecl.ty, &subst, None))
    }

    fn check_expr(&mut self, expr: &Expr) -> TypedExpr {
        let span = expr.span;
        match &expr.kind {
            ExprKind::Int(v) => self.typed(TypedExprKind::Int(*v), Type::Int, span),
            ExprKind::Float(v) => self.typed(TypedExprKind::Float(*v), Type::Float, span),
            ExprKind::Str(v) => self.typed(TypedExprKind::Str(v.clone()), Type::String, span),
            ExprKind::Bool(v) => self.typed(TypedExprKind::Bool(*v), Type::Bool, span),

            ExprKind::If(ie) => self.check_if_expr(ie),

            ExprKind::Var { name, type_args } => {
                if let Some(info) = self.lookup(name) {
                    if !type_args.is_empty() {
                        self.diags.push(diag(
                            format!("local `{name}` does not accept explicit type arguments"),
                            span,
                        ));
                        return self.poison(span);
                    }
                    self.note_use(&info);
                    return self.typed(
                        TypedExprKind::Local { id: info.id, name: name.clone() },
                        info.ty.clone(),
                        span,
                    );
                }
                if let Some(list) = self.overloads.get(name).cloned() {
                    if list.len() > 1 {
                        self.diags.push(diag(
                            format!("overloaded function `{name}` cannot be used as a value"),
                            span,
                        ));
                        return self.poison(span);
                    }
                    if let Some(internal) = list.first() {
                        if let Some(sig) = self.sigs.get(internal).cloned() {
                            return self.typed(
                                TypedExprKind::FnRef(internal.clone()),
                                Type::Fn { params: sig.params, ret: Box::new(sig.ret) },
                                span,
                            );
                        }
                    }
                }
                if let Some(sig) = self.sigs.get(name).cloned() {
                    if !type_args.is_empty() {
                        self.diags.push(diag(
                            format!("function `{name}` is not generic and takes no type arguments"),
                            span,
                        ));
                        return self.poison(span);
                    }
                    return self.typed(
                        TypedExprKind::FnRef(name.clone()),
                        Type::Fn { params: sig.params, ret: Box::new(sig.ret) },
                        span,
                    );
                }
                if let Some(template) = self.generic_fns.get(name).cloned() {
                    if type_args.is_empty() {
                        self.diags.push(diag(
                            format!("generic function `{name}` cannot be used as a value"),
                            span,
                        ));
                        return self.poison(span);
                    }
                    if type_args.len() != template.generics.len() {
                        self.diags.push(diag(
                            format!(
                                "generic function `{}` expects {} type argument{}, found {}",
                                name,
                                template.generics.len(),
                                if template.generics.len() == 1 { "" } else { "s" },
                                type_args.len()
                            ),
                            span,
                        ));
                        return self.poison(span);
                    }
                    let (mangled, param_tys, ret) = self.instantiate_generic(
                        &template,
                        &[],
                        type_args,
                        false,
                        None,
                        span,
                    );
                    return self.typed(
                        TypedExprKind::FnRef(mangled),
                        Type::Fn {
                            params: param_tys,
                            ret: Box::new(ret),
                        },
                        span,
                    );
                }
                if let Some((enum_name, variant)) = self.find_variant(name) {
                    return self.construct_variant(&enum_name, &variant, Vec::new(), span);
                }
                self.diags.push(diag(format!("undefined variable `{name}`"), span));
                self.poison(span)
            }

            ExprKind::Call { name, name_span, args, type_args } => {
                self.check_call(name, *name_span, args, type_args, span)
            }

            ExprKind::Array(elems) => {
                let typed: Vec<TypedExpr> = elems.iter().map(|e| self.check_expr(e)).collect();
                let elem = self.infer.fresh();
                for e in &typed {
                    if !self.infer.unify(&elem, &e.ty) {
                        self.diags.push(diag(
                            format!(
                                "mismatched types in array element: expected `{}`, found `{}`",
                                self.infer.concrete(&elem),
                                self.infer.concrete(&e.ty)
                            ),
                            e.span,
                        ));
                    }
                }
                self.typed(TypedExprKind::Array(typed), Type::Array(Box::new(elem)), span)
            }

            ExprKind::Tuple(elems) => {
                let typed: Vec<TypedExpr> = elems.iter().map(|e| self.check_expr(e)).collect();
                let ty = Type::Tuple(typed.iter().map(|e| e.ty.clone()).collect());
                self.typed(TypedExprKind::Tuple(typed), ty, span)
            }

            ExprKind::StructLit { name, name_span, fields } => {
                let mut typed_fields: Vec<(String, Span, TypedExpr)> = Vec::new();
                for f in fields {
                    let v = self.check_expr(&f.value);
                    typed_fields.push((f.name.clone(), f.name_span, v));
                }
                let Some(decl) = self.structs_src.get(name).cloned() else {
                    self.diags
                        .push(diag(format!("unknown struct `{name}`"), *name_span));
                    return self.poison(span);
                };
                let mut subst: HashMap<String, Type> = HashMap::new();
                let mut vars = Vec::new();
                for g in &decl.generics {
                    let v = self.infer.fresh();
                    subst.insert(g.name.clone(), v.clone());
                    vars.push(v);
                }
                let mut seen: HashSet<String> = HashSet::new();
                let mut init = Vec::new();
                for (fname, fspan, fval) in typed_fields {
                    if !seen.insert(fname.clone()) {
                        self.diags
                            .push(diag(format!("duplicate field `{fname}`"), fspan));
                        continue;
                    }
                    let Some(fdecl) = decl.fields.iter().find(|f| f.name == fname) else {
                        self.diags.push(diag(
                            format!("no field `{fname}` on struct `{name}`"),
                            fspan,
                        ));
                        continue;
                    };
                    let expected = self.resolve_type_expr(&fdecl.ty, &subst, None);
                    if !self.infer.unify(&expected, &fval.ty) {
                        self.diags.push(diag(
                            format!(
                                "mismatched types in field `{fname}` of `{name}`: expected `{}`, found `{}`",
                                self.infer.concrete(&expected),
                                self.infer.concrete(&fval.ty)
                            ),
                            fval.span,
                        ));
                    }
                    init.push(TypedFieldInit { name: fname, value: fval });
                }
                for fdecl in &decl.fields {
                    if !seen.contains(&fdecl.name) {
                        self.diags.push(diag(
                            format!(
                                "missing field `{}` in struct literal of `{name}`",
                                fdecl.name
                            ),
                            *name_span,
                        ));
                    }
                }
                let ty = Type::Struct(name.clone(), vars);
                self.typed(
                    TypedExprKind::StructLit { name: name.clone(), fields: init },
                    ty,
                    span,
                )
            }

            ExprKind::Field { base, name, name_span } => {
                let base_typed = self.check_expr(base);
                let base_ty = self.infer.resolve(&base_typed.ty);
                let ty = match &base_ty {
                    Type::Struct(sname, args) => {
                        self.struct_field_type(sname, args, name, *name_span).unwrap_or(Type::Unit)
                    }
                    Type::Tuple(elems) => {
                        let idx: usize = match name.parse() {
                            Ok(i) => i,
                            _ => {
                                self.diags.push(diag(
                                    format!("tuple index must be an integer, found `{name}`"),
                                    *name_span,
                                ));
                                return self.poison(span);
                            }
                        };
                        if idx >= elems.len() {
                            self.diags.push(diag(
                                format!(
                                    "tuple index `{idx}` out of range for type `{}`",
                                    self.infer.concrete(&base_typed.ty)
                                ),
                                *name_span,
                            ));
                            return self.poison(span);
                        }
                        elems[idx].clone()
                    }
                    _ => {
                        self.diags.push(diag(
                            format!(
                                "cannot access field `{name}` on type `{}`",
                                self.infer.concrete(&base_typed.ty)
                            ),
                            *name_span,
                        ));
                        Type::Unit
                    }
                };
                self.typed(
                    TypedExprKind::Field { base: Box::new(base_typed), name: name.clone() },
                    ty,
                    span,
                )
            }

            ExprKind::Index { base, index } => {
                let base_typed = self.check_expr(base);
                let index_typed = self.check_expr(index);
                let base_ty = self.infer.resolve(&base_typed.ty);
                let elem = match &base_ty {
                    Type::Array(e) => (**e).clone(),
                    // String indexing returns a one-character `String` ("" out of range).
                    Type::String => Type::String,
                    Type::Var(_) => {
                        let e = self.infer.fresh();
                        self.infer.unify(&base_typed.ty, &Type::Array(Box::new(e.clone())));
                        e
                    }
                    _ => {
                        self.diags.push(diag(
                            format!(
                                "cannot index type `{}`",
                                self.infer.concrete(&base_typed.ty)
                            ),
                            span,
                        ));
                        Type::Unit
                    }
                };
                if !self.infer.unify(&index_typed.ty, &Type::Int) {
                    self.diags.push(diag(
                        format!(
                            "array index must be `Int`, found `{}`",
                            self.infer.concrete(&index_typed.ty)
                        ),
                        index_typed.span,
                    ));
                }
                self.typed(
                    TypedExprKind::Index {
                        base: Box::new(base_typed),
                        index: Box::new(index_typed),
                    },
                    elem,
                    span,
                )
            }

            ExprKind::MethodCall { receiver, name, name_span, args } => {
                let receiver = self.check_expr(receiver);
                let typed_args: Vec<TypedExpr> =
                    args.iter().map(|a| self.check_expr(a)).collect();
                let recv_ty = self.infer.concrete(&receiver.ty);
                let candidates = self
                    .methods
                    .get(&(recv_ty.clone(), name.clone()))
                    .cloned()
                    .unwrap_or_default();
                if candidates.is_empty() {
                    // Try a generic method template for this type.
                    let struct_name = match &recv_ty {
                        Type::Struct(n, _) => Some(n.clone()),
                        _ => None,
                    };
                    if let Some(sn) = struct_name {
                        if let Some(template_name) =
                            self.generic_methods.get(&(sn.clone(), name.clone())).cloned()
                        {
                            if let Some(template) = self.generic_fns.get(&template_name).cloned() {
                                let mut all_args = vec![receiver.clone()];
                                all_args.extend(typed_args.clone());
                                let (mangled, param_tys, ret) = self.instantiate_generic(
                                    &template,
                                    &all_args,
                                    &[],
                                    true,
                                    Some(recv_ty.clone()),
                                    span,
                                );
                                self.methods
                                    .entry((recv_ty.clone(), name.clone()))
                                    .or_default()
                                    .push(mangled.clone());
                                self.fn_self.insert(mangled.clone(), recv_ty.clone());
                                let recv_span = receiver.span;
                                let recv_ty_clone = receiver.ty.clone();
                                let borrow = TypedExpr {
                                    kind: TypedExprKind::Borrow(Box::new(receiver)),
                                    ty: recv_ty_clone,
                                    span: recv_span,
                                };
                                let mut call_args = vec![borrow];
                                call_args.extend(typed_args);
                                self.expand_defaults(&mangled, &mut call_args);
                                return self.typed(
                                    TypedExprKind::Call {
                                        callee: Callee::User(mangled),
                                        args: call_args,
                                    },
                                    ret,
                                    span,
                                );
                            }
                        }
                    }
                    self.diags.push(diag(
                        format!("no method `{name}` for type `{}`", recv_ty.name()),
                        *name_span,
                    ));
                    return self.poison(span);
                }
                let mut matched: Vec<(String, FnSig, Infer)> = Vec::new();
                for internal in &candidates {
                    let Some(sig) = self.sigs.get(internal).cloned() else { continue };
                    let expected_argc = sig.params.len().saturating_sub(1);
                    let min = expected_argc.saturating_sub(self.default_count(internal));
                    if typed_args.len() < min || typed_args.len() > expected_argc {
                        continue;
                    }
                    let mut trial = self.infer.clone();
                    let mut ok = true;
                    if let Some(first) = sig.params.first() {
                        if !trial.unify(first, &receiver.ty) {
                            ok = false;
                        }
                    }
                    if ok {
                        for (arg, param) in typed_args.iter().zip(sig.params.iter().skip(1)) {
                            if !trial.unify(param, &arg.ty) {
                                ok = false;
                                break;
                            }
                        }
                    }
                    if ok {
                        matched.push((internal.clone(), sig, trial));
                    }
                }
                let (method_name, sig) = if matched.len() == 1 {
                    let (internal, sig, trial) = matched.pop().unwrap();
                    self.infer = trial;
                    (internal, sig)
                } else if matched.len() > 1 {
                    self.diags.push(diag(
                        format!(
                            "ambiguous call to overloaded method `{name}` for type `{}`",
                            recv_ty.name()
                        ),
                        span,
                    ));
                    return self.poison(span);
                } else {
                    let pick = candidates
                        .iter()
                        .find_map(|internal| {
                            let sig = self.sigs.get(internal).cloned()?;
                            let expected_argc = sig.params.len().saturating_sub(1);
                            let min = expected_argc.saturating_sub(self.default_count(internal));
                            if typed_args.len() >= min && typed_args.len() <= expected_argc {
                                Some((internal.clone(), sig))
                            } else {
                                None
                            }
                        })
                        .or_else(|| {
                            candidates.first().and_then(|internal| {
                                self.sigs
                                    .get(internal)
                                    .cloned()
                                    .map(|sig| (internal.clone(), sig))
                            })
                        });
                    let Some((internal, sig)) = pick else {
                        return self.poison(span);
                    };
                    let expected_argc = sig.params.len().saturating_sub(1);
                    let min = expected_argc.saturating_sub(self.default_count(&internal));
                    if typed_args.len() < min || typed_args.len() > expected_argc {
                        if min == expected_argc {
                            self.diags.push(diag(
                                format!(
                                    "method `{name}` expects {} argument{}, found {}",
                                    expected_argc,
                                    if expected_argc == 1 { "" } else { "s" },
                                    typed_args.len()
                                ),
                                span,
                            ));
                        } else {
                            self.diags.push(diag(
                                format!(
                                    "method `{name}` expects {min} to {expected_argc} arguments, found {}",
                                    typed_args.len()
                                ),
                                span,
                            ));
                        }
                    }
                    if let Some(first) = sig.params.first() {
                        if !self.infer.unify(first, &receiver.ty) {
                            self.diags.push(diag(
                                format!(
                                    "mismatched types in receiver of `{name}`: expected `{}`, found `{}`",
                                    self.infer.concrete(first),
                                    self.infer.concrete(&receiver.ty)
                                ),
                                receiver.span,
                            ));
                        }
                    }
                    for (i, (arg, param)) in
                        typed_args.iter().zip(sig.params.iter().skip(1)).enumerate()
                    {
                        if !self.infer.unify(param, &arg.ty) {
                            self.diags.push(diag(
                                format!(
                                    "mismatched types in argument {} of `{name}`: expected `{}`, found `{}`",
                                    i + 1,
                                    self.infer.concrete(param),
                                    self.infer.concrete(&arg.ty)
                                ),
                                arg.span,
                            ));
                        }
                    }
                    return self.poison(span);
                };
                let recv_span = receiver.span;
                let recv_ty_clone = receiver.ty.clone();
                let borrow = TypedExpr {
                    kind: TypedExprKind::Borrow(Box::new(receiver)),
                    ty: recv_ty_clone,
                    span: recv_span,
                };
                let mut call_args = vec![borrow];
                call_args.extend(typed_args);
                self.expand_defaults(&method_name, &mut call_args);
                self.typed(
                    TypedExprKind::Call {
                        callee: Callee::User(method_name),
                        args: call_args,
                    },
                    sig.ret,
                    span,
                )
            }

            ExprKind::Closure { params, ret, body } => {
                self.check_closure(params, ret, body, span)
            }

            ExprKind::Try { base } => {
                let inner = self.check_expr(base);
                let concrete = self.infer.concrete(&inner.ty);
                let ret = self.infer.concrete(&self.ret_ty);
                match &concrete {
                    Type::Enum(en, args) if en == "Option" && args.len() == 1 => {
                        match &ret {
                            Type::Enum(ren, rargs) if ren == "Option" && rargs.len() == 1 => {
                                return self.typed(
                                    TypedExprKind::Try {
                                        base: Box::new(inner),
                                        ret_ty: ret.clone(),
                                    },
                                    args[0].clone(),
                                    span,
                                );
                            }
                            _ => {
                                self.diags.push(diag(
                                    format!(
                                        "`?` on `Option` requires the enclosing function to return `Option`, found `{}`",
                                        ret.name()
                                    ),
                                    span,
                                ));
                            }
                        }
                    }
                    Type::Enum(en, args) if en == "Result" && args.len() == 2 => {
                        match &ret {
                            Type::Enum(ren, rargs) if ren == "Result" && rargs.len() == 2 => {
                                let err_ty = args[1].clone();
                                let ret_err = rargs[1].clone();
                                if !self.infer.unify(&ret_err, &err_ty) {
                                    self.diags.push(diag(
                                        format!(
                                            "mismatched error type in `?`: expected `{}`, found `{}`",
                                            self.infer.concrete(&ret_err),
                                            self.infer.concrete(&err_ty)
                                        ),
                                        span,
                                    ));
                                }
                                return self.typed(
                                    TypedExprKind::Try {
                                        base: Box::new(inner),
                                        ret_ty: ret.clone(),
                                    },
                                    args[0].clone(),
                                    span,
                                );
                            }
                            _ => {
                                self.diags.push(diag(
                                    format!(
                                        "`?` on `Result` requires the enclosing function to return `Result`, found `{}`",
                                        ret.name()
                                    ),
                                    span,
                                ));
                            }
                        }
                    }
                    _ => {
                        self.diags.push(diag(
                            format!(
                                "`?` expects `Result` or `Option`, found `{}`",
                                concrete.name()
                            ),
                            span,
                        ));
                    }
                }
                self.poison(span)
            }

            ExprKind::Unary { op, operand } => {
                let operand = self.check_expr(operand);
                let result = match op {
                    UnaryOp::Neg => {
                        let operand_ty = self.infer.resolve(&operand.ty);
                        match &operand_ty {
                            Type::Int | Type::Float => operand_ty,
                            Type::Var(_) => {
                                self.infer.unify(&operand.ty, &Type::Int);
                                Type::Int
                            }
                            _ => {
                                self.diags.push(diag(
                                    format!(
                                        "unary `-` expects `Int` or `Float`, found `{}`",
                                        self.infer.concrete(&operand.ty)
                                    ),
                                    span,
                                ));
                                operand_ty
                            }
                        }
                    }
                    UnaryOp::Not => {
                        let ty = operand.ty.clone();
                        self.expect_bool(ty, span, "operand of `!`");
                        Type::Bool
                    }
                };
                self.typed(
                    TypedExprKind::Unary { op: *op, operand: Box::new(operand) },
                    result,
                    span,
                )
            }

            ExprKind::Binary { op, lhs, rhs } => self.check_binary(*op, lhs, rhs, span),
        }
    }

    fn check_binary(&mut self, op: BinOp, lhs: &Expr, rhs: &Expr, span: Span) -> TypedExpr {
        let lhs = self.check_expr(lhs);
        let rhs = self.check_expr(rhs);
        let lt = lhs.ty.clone();
        let rt = rhs.ty.clone();

        let operand = self.infer.fresh();
        let unified = self.infer.unify(&operand, &lt) && self.infer.unify(&operand, &rt);
        let operand_ty = self.infer.resolve(&operand);
        let sym = op.symbol();
        let is_comparison = matches!(
            op,
            BinOp::And
                | BinOp::Or
                | BinOp::Eq
                | BinOp::Ne
                | BinOp::Lt
                | BinOp::Gt
                | BinOp::Le
                | BinOp::Ge
        );
        if !unified {
            self.diags.push(diag(
                format!(
                    "mismatched operand types for `{sym}`: `{}` and `{}`",
                    self.infer.concrete(&lt),
                    self.infer.concrete(&rt)
                ),
                span,
            ));
            let result = if is_comparison { Type::Bool } else { operand_ty };
            return self.typed(
                TypedExprKind::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs) },
                result,
                span,
            );
        }

        if let Some(method) = overload_method_name(op) {
            if !has_type_var(&operand_ty) {
                if let Some(overloaded) =
                    self.try_overloaded_binary(op, &operand_ty, method, &lhs, &rhs, span)
                {
                    return overloaded;
                }
            }
        }

        let not_defined = |concrete: Type| {
            diag(
                format!("operator `{sym}` is not defined for `{}`", concrete.name()),
                span,
            )
        };
        let result = match op {
            BinOp::And | BinOp::Or => {
                if operand_ty != Type::Bool {
                    self.diags.push(not_defined(self.infer.concrete(&operand_ty)));
                }
                Type::Bool
            }
            BinOp::Eq | BinOp::Ne => Type::Bool,
            BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge => {
                if !matches!(operand_ty, Type::Int | Type::Float | Type::String) {
                    self.diags.push(not_defined(self.infer.concrete(&operand_ty)));
                }
                Type::Bool
            }
            BinOp::Add => {
                if !matches!(operand_ty, Type::Int | Type::Float | Type::String) {
                    self.diags.push(not_defined(self.infer.concrete(&operand_ty)));
                }
                operand_ty
            }
            BinOp::Sub | BinOp::Mul | BinOp::Div => {
                if !matches!(operand_ty, Type::Int | Type::Float) {
                    self.diags.push(not_defined(self.infer.concrete(&operand_ty)));
                }
                operand_ty
            }
            BinOp::Rem => {
                if !matches!(operand_ty, Type::Int | Type::Float) {
                    self.diags.push(not_defined(self.infer.concrete(&operand_ty)));
                }
                operand_ty
            }
        };
        self.typed(
            TypedExprKind::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs) },
            result,
            span,
        )
    }

    fn try_overloaded_binary(
        &mut self,
        op: BinOp,
        operand_ty: &Type,
        method: &str,
        lhs: &TypedExpr,
        rhs: &TypedExpr,
        span: Span,
    ) -> Option<TypedExpr> {
        let method_name = self
            .methods
            .get(&(operand_ty.clone(), method.to_string()))?
            .first()?
            .clone();
        let sig = self.sigs.get(&method_name).cloned()?;
        let is_cmp = matches!(
            op,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge
        );
        if sig.params.len() != 2 {
            self.diags.push(diag(
                format!(
                    "operator `{}` method `{method}` expects 2 parameters, found {}",
                    op.symbol(),
                    sig.params.len()
                ),
                span,
            ));
            return Some(self.poison(span));
        }
        self.infer.unify(&sig.params[0], &lhs.ty);
        self.infer.unify(&sig.params[1], &rhs.ty);
        if is_cmp && !self.infer.unify(&sig.ret, &Type::Bool) {
            self.diags.push(diag(
                format!(
                    "operator `{}` method `{method}` must return `Bool`, found `{}`",
                    op.symbol(),
                    self.infer.concrete(&sig.ret)
                ),
                span,
            ));
        }
        let swap = matches!(op, BinOp::Gt | BinOp::Le);
        let borrow = |e: &TypedExpr| TypedExpr {
            kind: TypedExprKind::Borrow(Box::new(e.clone())),
            ty: e.ty.clone(),
            span: e.span,
        };
        let (a, b) = if swap { (borrow(rhs), borrow(lhs)) } else { (borrow(lhs), borrow(rhs)) };
        let call = TypedExpr {
            kind: TypedExprKind::Call {
                callee: Callee::User(method_name),
                args: vec![a, b],
            },
            ty: sig.ret.clone(),
            span,
        };
        let result = if is_cmp {
            let call = TypedExpr { ty: Type::Bool, ..call };
            if matches!(op, BinOp::Ne | BinOp::Le | BinOp::Ge) {
                TypedExpr {
                    kind: TypedExprKind::Unary { op: UnaryOp::Not, operand: Box::new(call) },
                    ty: Type::Bool,
                    span,
                }
            } else {
                call
            }
        } else {
            call
        };
        Some(result)
    }

    fn check_call(
        &mut self,
        name: &str,
        name_span: Span,
        args: &[Expr],
        type_args: &[TypeExpr],
        span: Span,
    ) -> TypedExpr {
        let typed_args: Vec<TypedExpr> = args.iter().map(|a| self.check_expr(a)).collect();

        if let Some(builtin) = builtin_of(name) {
            if !type_args.is_empty() {
                self.diags.push(diag(
                    format!("`{name}` does not accept explicit type arguments"),
                    name_span,
                ));
            }
            return self.check_builtin(name, builtin, typed_args, span);
        }

        if let Some(info) = self.lookup(name) {
            if !type_args.is_empty() {
                self.diags.push(diag(
                    format!("local function `{name}` does not accept explicit type arguments"),
                    name_span,
                ));
            }
            self.note_use(&info);
            let mut params: Vec<Type> = Vec::new();
            let mut ret = Type::Unit;
            let mut ok = true;
            match self.infer.resolve(&info.ty) {
                Type::Fn { params: ps, ret: r } => {
                    params = ps;
                    ret = *r;
                }
                Type::Var(_) => {
                    let ps: Vec<Type> =
                        (0..typed_args.len()).map(|_| self.infer.fresh()).collect();
                    let r = self.infer.fresh();
                    let fnty =
                        Type::Fn { params: ps.clone(), ret: Box::new(r.clone()) };
                    if self.infer.unify(&info.ty, &fnty) {
                        params = ps;
                        ret = r;
                    } else {
                        ok = false;
                    }
                }
                other => {
                    self.diags.push(diag(
                        format!(
                            "`{name}` is not a function (found `{}`)",
                            self.infer.concrete(&other)
                        ),
                        name_span,
                    ));
                    ok = false;
                }
            }
            if ok {
                if typed_args.len() != params.len() {
                    self.diags.push(diag(
                        format!(
                            "function `{name}` expects {} argument{}, found {}",
                            params.len(),
                            if params.len() == 1 { "" } else { "s" },
                            typed_args.len()
                        ),
                        span,
                    ));
                }
                for (i, (arg, param)) in typed_args.iter().zip(params.iter()).enumerate() {
                    if !self.infer.unify(param, &arg.ty) {
                        self.diags.push(diag(
                            format!(
                                "mismatched types in argument {} of `{name}`: expected `{}`, found `{}`",
                                i + 1,
                                self.infer.concrete(param),
                                self.infer.concrete(&arg.ty)
                            ),
                            arg.span,
                        ));
                    }
                }
            }
            let result_ty = if ok { ret } else { Type::Unit };
            return self.typed(
                TypedExprKind::Call {
                    callee: Callee::Local { id: info.id, name: name.to_string() },
                    args: typed_args,
                },
                result_ty,
                span,
            );
        }

        if let Some(candidates) = self.overloads.get(name).cloned() {
            if !type_args.is_empty() {
                for te in type_args {
                    let _ = self.resolve_type_expr(te, &HashMap::new(), self.current_self.clone());
                }
                self.diags.push(diag(
                    format!("function `{name}` is not generic and takes no type arguments"),
                    name_span,
                ));
            }
            let _ = name_span;
            return self.check_overload_call(name, &candidates, &typed_args, span);
        }
        if let Some(sig) = self.sigs.get(name).cloned() {
            if !type_args.is_empty() {
                for te in type_args {
                    let _ = self.resolve_type_expr(te, &HashMap::new(), self.current_self.clone());
                }
                self.diags.push(diag(
                    format!("function `{name}` is not generic and takes no type arguments"),
                    name_span,
                ));
            }
            let mut args = typed_args;
            self.expand_defaults(name, &mut args);
            if args.len() != sig.params.len() {
                self.diags.push(diag(
                    format!(
                        "function `{name}` expects {} argument{}, found {}",
                        sig.params.len(),
                        if sig.params.len() == 1 { "" } else { "s" },
                        args.len()
                    ),
                    span,
                ));
            }
            for (i, (arg, param)) in args.iter().zip(sig.params.iter()).enumerate() {
                if !self.infer.unify(param, &arg.ty) {
                    self.diags.push(diag(
                        format!(
                            "mismatched types in argument {} of `{name}`: expected `{}`, found `{}`",
                            i + 1,
                            self.infer.concrete(param),
                            self.infer.concrete(&arg.ty)
                        ),
                        arg.span,
                    ));
                }
            }
            return self.typed(
                TypedExprKind::Call { callee: Callee::User(name.to_string()), args },
                sig.ret,
                span,
            );
        }

        if let Some(template) = self.generic_fns.get(name).cloned() {
            let (mangled, _, ret) =
                self.instantiate_generic(&template, &typed_args, type_args, true, None, span);
            return self.typed(
                TypedExprKind::Call { callee: Callee::User(mangled), args: typed_args },
                ret,
                span,
            );
        }

        if let Some((enum_name, variant)) = self.find_variant(name) {
            if !type_args.is_empty() {
                self.diags.push(diag(
                    "enum variants do not take explicit type arguments",
                    name_span,
                ));
            }
            return self.construct_variant(&enum_name, &variant, typed_args, span);
        }

        self.diags.push(
            diag(format!("undefined function `{name}`"), name_span)
                .with_help("check the spelling or define the function at the top level"),
        );
        TypedExpr {
            kind: TypedExprKind::Call {
                callee: Callee::User(name.to_string()),
                args: typed_args,
            },
            ty: Type::Unit,
            span,
        }
    }

    fn check_overload_call(
        &mut self,
        name: &str,
        candidates: &[String],
        typed_args: &[TypedExpr],
        span: Span,
    ) -> TypedExpr {
        let mut matched: Vec<(String, FnSig, Infer)> = Vec::new();
        for internal in candidates {
            let Some(sig) = self.sigs.get(internal).cloned() else { continue };
            let min = self.min_args(internal, sig.params.len());
            if typed_args.len() < min || typed_args.len() > sig.params.len() {
                continue;
            }
            let mut trial = self.infer.clone();
            let mut ok = true;
            for (arg, param) in typed_args.iter().zip(sig.params.iter()) {
                if !trial.unify(param, &arg.ty) {
                    ok = false;
                    break;
                }
            }
            if ok {
                matched.push((internal.clone(), sig, trial));
            }
        }
        if matched.len() == 1 {
            let (internal, sig, trial) = matched.pop().unwrap();
            self.infer = trial;
            let mut args = typed_args.to_vec();
            self.expand_defaults(&internal, &mut args);
            return self.typed(
                TypedExprKind::Call { callee: Callee::User(internal), args },
                sig.ret,
                span,
            );
        }
        if matched.len() > 1 {
            self.diags.push(diag(
                format!("ambiguous call to overloaded function `{name}`"),
                span,
            ));
            return self.poison(span);
        }
        let pick = candidates
            .iter()
            .find_map(|internal| {
                let sig = self.sigs.get(internal).cloned()?;
                let min = self.min_args(internal, sig.params.len());
                if typed_args.len() >= min && typed_args.len() <= sig.params.len() {
                    Some((internal.clone(), sig))
                } else {
                    None
                }
            })
            .or_else(|| {
                candidates.first().and_then(|internal| {
                    self.sigs
                        .get(internal)
                        .cloned()
                        .map(|sig| (internal.clone(), sig))
                })
            });
        let Some((internal, sig)) = pick else {
            return self.poison(span);
        };
        let min = self.min_args(&internal, sig.params.len());
        if typed_args.len() < min || typed_args.len() > sig.params.len() {
            self.diags.push(diag(
                arity_message(name, min, sig.params.len(), typed_args.len()),
                span,
            ));
        } else {
            for (i, (arg, param)) in typed_args.iter().zip(sig.params.iter()).enumerate() {
                if !self.infer.unify(param, &arg.ty) {
                    self.diags.push(diag(
                        format!(
                            "mismatched types in argument {} of `{name}`: expected `{}`, found `{}`",
                            i + 1,
                            self.infer.concrete(param),
                            self.infer.concrete(&arg.ty)
                        ),
                        arg.span,
                    ));
                }
            }
        }
        self.poison(span)
    }

    fn check_builtin(
        &mut self,
        name: &str,
        builtin: Builtin,
        args: Vec<TypedExpr>,
        span: Span,
    ) -> TypedExpr {
        let n = args.len();
        let result = match builtin {
            Builtin::Print | Builtin::PrintDebug => {
                if n != 1 {
                    self.diags.push(diag(
                        format!("`{name}` expects 1 argument, found {n}"),
                        span,
                    ));
                } else if self.infer.concrete(&args[0].ty) == Type::Unit {
                    self.diags
                        .push(diag(format!("`{name}` cannot print a `Unit` value"), args[0].span));
                }
                Type::Unit
            }
            Builtin::Len => {
                if n != 1 {
                    self.diags
                        .push(diag(format!("`len` expects 1 argument, found {n}"), span));
                } else {
                    match self.infer.resolve(&args[0].ty) {
                        Type::Array(_) | Type::String => {}
                        Type::Var(_) => {
                            let e = self.infer.fresh();
                            self.infer.unify(&args[0].ty, &Type::Array(Box::new(e)));
                        }
                        _ => {
                            self.diags.push(diag(
                                format!(
                                    "`len` expects an array or string, found `{}`",
                                    self.infer.concrete(&args[0].ty)
                                ),
                                args[0].span,
                            ));
                        }
                    }
                }
                Type::Int
            }
            Builtin::Push => {
                if n != 2 {
                    self.diags
                        .push(diag(format!("`push` expects 2 arguments, found {n}"), span));
                    Type::Unit
                } else {
                    match place_root_name(&args[0].kind) {
                        None => {
                            self.diags.push(diag(
                                "`push` expects a variable as its first argument",
                                span,
                            ));
                        }
                        Some(root) => {
                            if let Some(info) = self.lookup(&root) {
                                if info.frame_depth < self.frames.len() {
                                    self.diags.push(diag(
                                        format!("cannot push to captured variable `{root}`"),
                                        span,
                                    ));
                                } else if !info.mutable {
                                    self.diags.push(diag(
                                        format!(
                                            "cannot push to immutable variable `{root}`; declare it with `var`"
                                        ),
                                        span,
                                    ));
                                }
                            }
                        }
                    }
                    let elem = match self.infer.resolve(&args[0].ty) {
                        Type::Array(e) => Some(*e),
                        Type::Var(_) => {
                            let e = self.infer.fresh();
                            self.infer.unify(&args[0].ty, &Type::Array(Box::new(e.clone())));
                            Some(e)
                        }
                        _ => {
                            self.diags.push(diag(
                                format!(
                                    "`push` expects an array as its first argument, found `{}`",
                                    self.infer.concrete(&args[0].ty)
                                ),
                                args[0].span,
                            ));
                            None
                        }
                    };
                    if let Some(e) = elem {
                        if !self.infer.unify(&e, &args[1].ty) {
                            self.diags.push(diag(
                                format!(
                                    "mismatched types in `push`: expected `{}`, found `{}`",
                                    self.infer.concrete(&e),
                                    self.infer.concrete(&args[1].ty)
                                ),
                                args[1].span,
                            ));
                        }
                    }
                    Type::Unit
                }
            }
            Builtin::Spawn => {
                if n == 0 {
                    self.diags.push(diag(
                        "`spawn` expects at least 1 argument, found 0",
                        span,
                    ));
                    Type::Unit
                } else {
                    let fn_ty = match self.infer.resolve(&args[0].ty) {
                        Type::Fn { params, ret } => Some((params, *ret)),
                        Type::Var(_) => {
                            let params: Vec<Type> =
                                (0..n - 1).map(|_| self.infer.fresh()).collect();
                            let ret = self.infer.fresh();
                            let fnty = Type::Fn {
                                params: params.clone(),
                                ret: Box::new(ret.clone()),
                            };
                            self.infer.unify(&args[0].ty, &fnty);
                            Some((params, ret))
                        }
                        _ => {
                            self.diags.push(diag(
                                format!(
                                    "`spawn` expects a function as its first argument, found `{}`",
                                    self.infer.concrete(&args[0].ty)
                                ),
                                args[0].span,
                            ));
                            None
                        }
                    };
                    match fn_ty {
                        Some((params, ret)) => {
                            let found = n - 1;
                            if found != params.len() {
                                self.diags.push(diag(
                                    format!(
                                        "function passed to `spawn` expects {} argument{}, found {}",
                                        params.len(),
                                        if params.len() == 1 { "" } else { "s" },
                                        found
                                    ),
                                    span,
                                ));
                            }
                            for (i, (arg, param)) in
                                args.iter().skip(1).zip(params.iter()).enumerate()
                            {
                                if !self.infer.unify(param, &arg.ty) {
                                    self.diags.push(diag(
                                        format!(
                                            "mismatched types in argument {} of `spawn`: expected `{}`, found `{}`",
                                            i + 1,
                                            self.infer.concrete(param),
                                            self.infer.concrete(&arg.ty)
                                        ),
                                        arg.span,
                                    ));
                                }
                            }
                            Type::Task(Box::new(ret))
                        }
                        None => Type::Unit,
                    }
                }
            }
            Builtin::Await => {
                if n != 1 {
                    self.diags
                        .push(diag(format!("`await` expects 1 argument, found {n}"), span));
                    Type::Unit
                } else {
                    match self.infer.resolve(&args[0].ty) {
                        Type::Task(e) => *e,
                        Type::Var(_) => {
                            let e = self.infer.fresh();
                            self.infer.unify(&args[0].ty, &Type::Task(Box::new(e.clone())));
                            e
                        }
                        _ => {
                            self.diags.push(diag(
                                format!(
                                    "`await` expects a `Task`, found `{}`",
                                    self.infer.concrete(&args[0].ty)
                                ),
                                args[0].span,
                            ));
                            Type::Unit
                        }
                    }
                }
            }
            Builtin::Channel => {
                if n != 0 {
                    self.diags
                        .push(diag(format!("`channel` expects 0 arguments, found {n}"), span));
                }
                let e = self.infer.fresh();
                Type::Channel(Box::new(e))
            }
            Builtin::Send => {
                if n != 2 {
                    self.diags
                        .push(diag(format!("`send` expects 2 arguments, found {n}"), span));
                    Type::Unit
                } else {
                    let elem = match self.infer.resolve(&args[0].ty) {
                        Type::Channel(e) => Some(*e),
                        Type::Var(_) => {
                            let e = self.infer.fresh();
                            self.infer.unify(&args[0].ty, &Type::Channel(Box::new(e.clone())));
                            Some(e)
                        }
                        _ => {
                            self.diags.push(diag(
                                format!(
                                    "`send` expects a `Channel` as its first argument, found `{}`",
                                    self.infer.concrete(&args[0].ty)
                                ),
                                args[0].span,
                            ));
                            None
                        }
                    };
                    if let Some(e) = elem {
                        if !self.infer.unify(&e, &args[1].ty) {
                            self.diags.push(diag(
                                format!(
                                    "mismatched types in `send`: expected `{}`, found `{}`",
                                    self.infer.concrete(&e),
                                    self.infer.concrete(&args[1].ty)
                                ),
                                args[1].span,
                            ));
                        }
                    }
                    Type::Unit
                }
            }
            Builtin::Recv => {
                if n != 1 {
                    self.diags
                        .push(diag(format!("`recv` expects 1 argument, found {n}"), span));
                    Type::Unit
                } else {
                    match self.infer.resolve(&args[0].ty) {
                        Type::Channel(e) => *e,
                        Type::Var(_) => {
                            let e = self.infer.fresh();
                            self.infer.unify(&args[0].ty, &Type::Channel(Box::new(e.clone())));
                            e
                        }
                        _ => {
                            self.diags.push(diag(
                                format!(
                                    "`recv` expects a `Channel`, found `{}`",
                                    self.infer.concrete(&args[0].ty)
                                ),
                                args[0].span,
                            ));
                            Type::Unit
                        }
                    }
                }
            }
            Builtin::Close => {
                if n != 1 {
                    self.diags
                        .push(diag(format!("`close` expects 1 argument, found {n}"), span));
                } else if !matches!(
                    self.infer.resolve(&args[0].ty),
                    Type::Channel(_) | Type::Var(_)
                ) {
                    self.diags.push(diag(
                        format!(
                            "`close` expects a `Channel`, found `{}`",
                            self.infer.concrete(&args[0].ty)
                        ),
                        args[0].span,
                    ));
                }
                Type::Unit
            }
            Builtin::TrySend => {
                if n != 2 {
                    self.diags
                        .push(diag(format!("`try_send` expects 2 arguments, found {n}"), span));
                    Type::Bool
                } else {
                    let elem = match self.infer.resolve(&args[0].ty) {
                        Type::Channel(e) => Some(*e),
                        Type::Var(_) => {
                            let e = self.infer.fresh();
                            self.infer.unify(&args[0].ty, &Type::Channel(Box::new(e.clone())));
                            Some(e)
                        }
                        _ => {
                            self.diags.push(diag(
                                format!(
                                    "`try_send` expects a `Channel` as its first argument, found `{}`",
                                    self.infer.concrete(&args[0].ty)
                                ),
                                args[0].span,
                            ));
                            None
                        }
                    };
                    if let Some(e) = elem {
                        if !self.infer.unify(&e, &args[1].ty) {
                            self.diags.push(diag(
                                format!(
                                    "mismatched types in `try_send`: expected `{}`, found `{}`",
                                    self.infer.concrete(&e),
                                    self.infer.concrete(&args[1].ty)
                                ),
                                args[1].span,
                            ));
                        }
                    }
                    Type::Bool
                }
            }
            Builtin::TryRecv => {
                if n != 1 {
                    self.diags
                        .push(diag(format!("`try_recv` expects 1 argument, found {n}"), span));
                    Type::Unit
                } else {
                    let elem = match self.infer.resolve(&args[0].ty) {
                        Type::Channel(e) => *e,
                        Type::Var(_) => {
                            let e = self.infer.fresh();
                            self.infer.unify(&args[0].ty, &Type::Channel(Box::new(e.clone())));
                            e
                        }
                        _ => {
                            self.diags.push(diag(
                                format!(
                                    "`try_recv` expects a `Channel`, found `{}`",
                                    self.infer.concrete(&args[0].ty)
                                ),
                                args[0].span,
                            ));
                            Type::Unit
                        }
                    };
                    self.std_option(elem, span)
                }
            }
            Builtin::ChannelBounded => {
                if n != 1 {
                    self.diags.push(diag(
                        format!("`channel_bounded` expects 1 argument, found {n}"),
                        span,
                    ));
                } else if !self.infer.unify(&args[0].ty, &Type::Int) {
                    self.diags.push(diag(
                        format!(
                            "`channel_bounded` expects an `Int` capacity, found `{}`",
                            self.infer.concrete(&args[0].ty)
                        ),
                        args[0].span,
                    ));
                }
                let e = self.infer.fresh();
                Type::Channel(Box::new(e))
            }
            Builtin::SendTimeout => {
                if n != 3 {
                    self.diags.push(diag(
                        format!("`send_timeout` expects 3 arguments, found {n}"),
                        span,
                    ));
                } else {
                    let elem = match self.infer.resolve(&args[0].ty) {
                        Type::Channel(e) => Some(*e),
                        Type::Var(_) => {
                            let e = self.infer.fresh();
                            self.infer.unify(&args[0].ty, &Type::Channel(Box::new(e.clone())));
                            Some(e)
                        }
                        _ => {
                            self.diags.push(diag(
                                format!(
                                    "`send_timeout` expects a `Channel` as its first argument, found `{}`",
                                    self.infer.concrete(&args[0].ty)
                                ),
                                args[0].span,
                            ));
                            None
                        }
                    };
                    if let Some(e) = elem {
                        if !self.infer.unify(&e, &args[1].ty) {
                            self.diags.push(diag(
                                format!(
                                    "mismatched types in `send_timeout`: expected `{}`, found `{}`",
                                    self.infer.concrete(&e),
                                    self.infer.concrete(&args[1].ty)
                                ),
                                args[1].span,
                            ));
                        }
                    }
                    if !self.infer.unify(&args[2].ty, &Type::Int) {
                        self.diags.push(diag(
                            format!(
                                "`send_timeout` expects an `Int` timeout, found `{}`",
                                self.infer.concrete(&args[2].ty)
                            ),
                            args[2].span,
                        ));
                    }
                }
                Type::Bool
            }
            Builtin::RecvTimeout => {
                if n != 2 {
                    self.diags.push(diag(
                        format!("`recv_timeout` expects 2 arguments, found {n}"),
                        span,
                    ));
                    Type::Unit
                } else {
                    let elem = match self.infer.resolve(&args[0].ty) {
                        Type::Channel(e) => *e,
                        Type::Var(_) => {
                            let e = self.infer.fresh();
                            self.infer.unify(&args[0].ty, &Type::Channel(Box::new(e.clone())));
                            e
                        }
                        _ => {
                            self.diags.push(diag(
                                format!(
                                    "`recv_timeout` expects a `Channel`, found `{}`",
                                    self.infer.concrete(&args[0].ty)
                                ),
                                args[0].span,
                            ));
                            Type::Unit
                        }
                    };
                    if !self.infer.unify(&args[1].ty, &Type::Int) {
                        self.diags.push(diag(
                            format!(
                                "`recv_timeout` expects an `Int` timeout, found `{}`",
                                self.infer.concrete(&args[1].ty)
                            ),
                            args[1].span,
                        ));
                    }
                    self.std_option(elem, span)
                }
            }
            Builtin::Cancel => {
                if n != 1 {
                    self.diags
                        .push(diag(format!("`cancel` expects 1 argument, found {n}"), span));
                } else {
                    match self.infer.resolve(&args[0].ty) {
                        Type::Task(_) => {}
                        Type::Var(_) => {
                            let e = self.infer.fresh();
                            self.infer.unify(&args[0].ty, &Type::Task(Box::new(e)));
                        }
                        _ => {
                            self.diags.push(diag(
                                format!(
                                    "`cancel` expects a `Task`, found `{}`",
                                    self.infer.concrete(&args[0].ty)
                                ),
                                args[0].span,
                            ));
                        }
                    }
                }
                Type::Unit
            }
            Builtin::IsCancelled => {
                if n != 0 {
                    self.diags.push(diag(
                        format!("`is_cancelled` expects 0 arguments, found {n}"),
                        span,
                    ));
                }
                Type::Bool
            }
            Builtin::IsFinished => {
                if n != 1 {
                    self.diags.push(diag(
                        format!("`is_finished` expects 1 argument, found {n}"),
                        span,
                    ));
                } else {
                    match self.infer.resolve(&args[0].ty) {
                        Type::Task(_) => {}
                        Type::Var(_) => {
                            let e = self.infer.fresh();
                            self.infer.unify(&args[0].ty, &Type::Task(Box::new(e)));
                        }
                        _ => {
                            self.diags.push(diag(
                                format!(
                                    "`is_finished` expects a `Task`, found `{}`",
                                    self.infer.concrete(&args[0].ty)
                                ),
                                args[0].span,
                            ));
                        }
                    }
                }
                Type::Bool
            }
            Builtin::AwaitTimeout => {
                if n != 2 {
                    self.diags.push(diag(
                        format!("`await_timeout` expects 2 arguments, found {n}"),
                        span,
                    ));
                    Type::Unit
                } else {
                    let elem = match self.infer.resolve(&args[0].ty) {
                        Type::Task(e) => *e,
                        Type::Var(_) => {
                            let e = self.infer.fresh();
                            self.infer.unify(&args[0].ty, &Type::Task(Box::new(e.clone())));
                            e
                        }
                        _ => {
                            self.diags.push(diag(
                                format!(
                                    "`await_timeout` expects a `Task`, found `{}`",
                                    self.infer.concrete(&args[0].ty)
                                ),
                                args[0].span,
                            ));
                            Type::Unit
                        }
                    };
                    if !self.infer.unify(&args[1].ty, &Type::Int) {
                        self.diags.push(diag(
                            format!(
                                "`await_timeout` expects an `Int` timeout, found `{}`",
                                self.infer.concrete(&args[1].ty)
                            ),
                            args[1].span,
                        ));
                    }
                    self.std_option(elem, span)
                }
            }
            Builtin::Detach => {
                if n != 1 {
                    self.diags
                        .push(diag(format!("`detach` expects 1 argument, found {n}"), span));
                } else {
                    match self.infer.resolve(&args[0].ty) {
                        Type::Task(_) => {}
                        Type::Var(_) => {
                            let e = self.infer.fresh();
                            self.infer.unify(&args[0].ty, &Type::Task(Box::new(e)));
                        }
                        _ => {
                            self.diags.push(diag(
                                format!(
                                    "`detach` expects a `Task`, found `{}`",
                                    self.infer.concrete(&args[0].ty)
                                ),
                                args[0].span,
                            ));
                        }
                    }
                }
                Type::Unit
            }
            Builtin::ScopeNew => {
                if n != 0 {
                    self.diags.push(diag(
                        format!("`scope_new` expects 0 arguments, found {n}"),
                        span,
                    ));
                }
                Type::Int
            }
            Builtin::ScopeAttach => {
                if n != 2 {
                    self.diags.push(diag(
                        format!("`scope_attach` expects 2 arguments, found {n}"),
                        span,
                    ));
                } else {
                    if !self.infer.unify(&args[0].ty, &Type::Int) {
                        self.diags.push(diag(
                            format!(
                                "`scope_attach` expects a scope handle (`Int`), found `{}`",
                                self.infer.concrete(&args[0].ty)
                            ),
                            args[0].span,
                        ));
                    }
                    match self.infer.resolve(&args[1].ty) {
                        Type::Task(_) => {}
                        Type::Var(_) => {
                            let e = self.infer.fresh();
                            self.infer.unify(&args[1].ty, &Type::Task(Box::new(e)));
                        }
                        _ => {
                            self.diags.push(diag(
                                format!(
                                    "`scope_attach` expects a `Task`, found `{}`",
                                    self.infer.concrete(&args[1].ty)
                                ),
                                args[1].span,
                            ));
                        }
                    }
                }
                Type::Unit
            }
            Builtin::ScopeWait | Builtin::ScopeCancel => {
                let name = if builtin == Builtin::ScopeWait { "scope_wait" } else { "scope_cancel" };
                if n != 1 {
                    self.diags
                        .push(diag(format!("`{name}` expects 1 argument, found {n}"), span));
                } else if !self.infer.unify(&args[0].ty, &Type::Int) {
                    self.diags.push(diag(
                        format!(
                            "`{name}` expects a scope handle (`Int`), found `{}`",
                            self.infer.concrete(&args[0].ty)
                        ),
                        args[0].span,
                    ));
                }
                Type::Unit
            }
            Builtin::Str => {
                if n != 1 {
                    self.diags
                        .push(diag(format!("`str` expects 1 argument, found {n}"), span));
                } else {
                    match self.infer.resolve(&args[0].ty) {
                        Type::Int | Type::Float | Type::Bool | Type::String | Type::Var(_) => {}
                        _ => {
                            self.diags.push(diag(
                                format!(
                                    "`str` expects `Int`, `Float`, `Bool`, or `String`, found `{}`",
                                    self.infer.concrete(&args[0].ty)
                                ),
                                args[0].span,
                            ));
                        }
                    }
                }
                Type::String
            }
            Builtin::ToInt => {
                if n != 1 {
                    self.diags
                        .push(diag(format!("`to_int` expects 1 argument, found {n}"), span));
                } else if !self.infer.unify(&args[0].ty, &Type::Float) {
                    self.diags.push(diag(
                        format!(
                            "`to_int` expects a `Float`, found `{}`",
                            self.infer.concrete(&args[0].ty)
                        ),
                        args[0].span,
                    ));
                }
                Type::Int
            }
            Builtin::ToFloat => {
                if n != 1 {
                    self.diags
                        .push(diag(format!("`to_float` expects 1 argument, found {n}"), span));
                } else if !self.infer.unify(&args[0].ty, &Type::Int) {
                    self.diags.push(diag(
                        format!(
                            "`to_float` expects an `Int`, found `{}`",
                            self.infer.concrete(&args[0].ty)
                        ),
                        args[0].span,
                    ));
                }
                Type::Float
            }
            Builtin::ParseInt => {
                if n != 1 {
                    self.diags
                        .push(diag(format!("`parse_int` expects 1 argument, found {n}"), span));
                    Type::Unit
                } else {
                    if !self.infer.unify(&args[0].ty, &Type::String) {
                        self.diags.push(diag(
                            format!(
                                "`parse_int` expects a `String`, found `{}`",
                                self.infer.concrete(&args[0].ty)
                            ),
                            args[0].span,
                        ));
                    }
                    self.std_option(Type::Int, span)
                }
            }
            Builtin::ParseFloat => {
                if n != 1 {
                    self.diags
                        .push(diag(format!("`parse_float` expects 1 argument, found {n}"), span));
                    Type::Unit
                } else {
                    if !self.infer.unify(&args[0].ty, &Type::String) {
                        self.diags.push(diag(
                            format!(
                                "`parse_float` expects a `String`, found `{}`",
                                self.infer.concrete(&args[0].ty)
                            ),
                            args[0].span,
                        ));
                    }
                    self.std_option(Type::Float, span)
                }
            }
            Builtin::FormatFloat => {
                if n != 2 {
                    self.diags.push(diag(
                        format!("`format_float` expects 2 arguments, found {n}"),
                        span,
                    ));
                } else {
                    if !self.infer.unify(&args[0].ty, &Type::Float) {
                        self.diags.push(diag(
                            format!(
                                "`format_float` expects a `Float`, found `{}`",
                                self.infer.concrete(&args[0].ty)
                            ),
                            args[0].span,
                        ));
                    }
                    if !self.infer.unify(&args[1].ty, &Type::Int) {
                        self.diags.push(diag(
                            format!(
                                "`format_float` expects an `Int` number of decimals, found `{}`",
                                self.infer.concrete(&args[1].ty)
                            ),
                            args[1].span,
                        ));
                    }
                }
                Type::String
            }
            Builtin::Assert => {
                if n == 0 || n > 2 {
                    self.diags.push(diag(
                        format!("`assert` expects 1 or 2 arguments, found {n}"),
                        span,
                    ));
                } else {
                    if !self.infer.unify(&args[0].ty, &Type::Bool) {
                        self.diags.push(diag(
                            format!(
                                "`assert` expects a `Bool` condition, found `{}`",
                                self.infer.concrete(&args[0].ty)
                            ),
                            args[0].span,
                        ));
                    }
                    if n == 2 && !self.infer.unify(&args[1].ty, &Type::String) {
                        self.diags.push(diag(
                            format!(
                                "`assert` expects a `String` message, found `{}`",
                                self.infer.concrete(&args[1].ty)
                            ),
                            args[1].span,
                        ));
                    }
                }
                Type::Unit
            }
            Builtin::Clone => {
                let mut result = Type::Unit;
                if n != 1 {
                    self.diags
                        .push(diag(format!("`clone` expects 1 argument, found {n}"), span));
                } else {
                    if matches!(self.infer.resolve(&args[0].ty), Type::Task(_)) {
                        self.diags.push(diag(
                            "`clone` cannot clone a `Task` value",
                            args[0].span,
                        ));
                    }
                    result = args[0].ty.clone();
                }
                result
            }
            Builtin::Std(id) => self.check_std_builtin(id, &args, span),
        };
        self.typed(
            TypedExprKind::Call { callee: Callee::Builtin(builtin), args },
            result,
            span,
        )
    }

    fn std_option(&mut self, inner: Type, span: Span) -> Type {
        self.ensure_enum("Option", vec![inner], span)
    }

    fn std_result(&mut self, ok: Type, err: Type, span: Span) -> Type {
        self.ensure_enum("Result", vec![ok, err], span)
    }

    /// Check a call to a native standard-library builtin and return its type.
    fn check_std_builtin(&mut self, id: u16, args: &[TypedExpr], span: Span) -> Type {
        let sname = std_builtin_name(id);
        let (params, ret): (Vec<Type>, Type) = match sname {
            "std_collections_hashmap_new" => (vec![], Type::Int),
            "std_collections_hashmap_set" => (
                vec![Type::Int, Type::String, Type::String],
                Type::Unit,
            ),
            "std_collections_hashmap_get" | "std_collections_hashmap_remove" => (
                vec![Type::Int, Type::String],
                self.std_option(Type::String, span),
            ),
            "std_collections_hashmap_contains" => {
                (vec![Type::Int, Type::String], Type::Bool)
            }
            "std_collections_hashmap_len" => (vec![Type::Int], Type::Int),
            "std_collections_hashmap_keys" | "std_collections_hashmap_values" => {
                (vec![Type::Int], Type::Array(Box::new(Type::String)))
            }
            "std_collections_hashmap_clear" => (vec![Type::Int], Type::Unit),
            "std_fs_read" => (
                vec![Type::String],
                self.std_result(Type::String, Type::String, span),
            ),
            "std_fs_write" | "std_fs_append" => (
                vec![Type::String, Type::String],
                self.std_result(Type::Int, Type::String, span),
            ),
            "std_fs_delete" | "std_fs_create_dir" | "std_fs_create_dir_all"
            | "std_fs_remove_dir" | "std_fs_remove_dir_all" | "std_fs_copy_file"
            | "std_fs_rename" | "std_env_set_cwd" => (
                if matches!(sname, "std_fs_copy_file" | "std_fs_rename") {
                    vec![Type::String, Type::String]
                } else {
                    vec![Type::String]
                },
                self.std_result(Type::Bool, Type::String, span),
            ),
            "std_fs_exists" | "std_fs_is_dir" | "std_fs_is_file" => {
                (vec![Type::String], Type::Bool)
            }
            "std_fs_list_dir" => (
                vec![Type::String],
                self.std_result(Type::Array(Box::new(Type::String)), Type::String, span),
            ),
            "std_io_read_line" => (vec![], self.std_option(Type::String, span)),
            "std_io_read_all" => (vec![], Type::String),
            "std_io_write" | "std_io_writeln" | "std_io_eprintln" => {
                (vec![Type::String], Type::Unit)
            }
            "std_str_contains" | "std_str_starts_with" | "std_str_ends_with" => {
                (vec![Type::String, Type::String], Type::Bool)
            }
            "std_str_split" => (
                vec![Type::String, Type::String],
                Type::Array(Box::new(Type::String)),
            ),
            "std_str_join" => (
                vec![
                    Type::Array(Box::new(Type::String)),
                    Type::String,
                ],
                Type::String,
            ),
            "std_str_replace" => (
                vec![Type::String, Type::String, Type::String],
                Type::String,
            ),
            "std_str_trim" | "std_str_upper" | "std_str_lower" => {
                (vec![Type::String], Type::String)
            }
            "std_str_index_of" => (vec![Type::String, Type::String], Type::Int),
            "std_str_repeat" => (vec![Type::String, Type::Int], Type::String),
            "std_str_substring" => (
                vec![Type::String, Type::Int, Type::Int],
                Type::String,
            ),
            "std_str_char_at" => (vec![Type::String, Type::Int], Type::String),
            "std_str_chars" => (
                vec![Type::String],
                Type::Array(Box::new(Type::String)),
            ),
            "std_str_format" => (
                vec![
                    Type::String,
                    Type::Array(Box::new(Type::String)),
                ],
                Type::String,
            ),
            "std_str_buffer_new" => (vec![], Type::Int),
            "std_str_buffer_push" => (vec![Type::Int, Type::String], Type::Unit),
            "std_str_buffer_len" => (vec![Type::Int], Type::Int),
            "std_str_buffer_to_string" => (vec![Type::Int], Type::String),
            "std_str_buffer_clear" => (vec![Type::Int], Type::Unit),
            "std_env_get" => (vec![Type::String], self.std_option(Type::String, span)),
            "std_env_set" => (vec![Type::String, Type::String], Type::Unit),
            "std_env_remove" => (vec![Type::String], Type::Unit),
            "std_env_vars" | "std_env_args" => {
                (vec![], Type::Array(Box::new(Type::String)))
            }
            "std_env_exit" | "std_time_sleep_ms" => (vec![Type::Int], Type::Unit),
            "std_env_cwd" => (vec![], Type::String),
            "std_time_now_ms" | "std_time_now_ns" | "std_time_monotonic_ms"
            | "std_process_pid" => (vec![], Type::Int),
            "std_process_run" => (
                vec![
                    Type::String,
                    Type::Array(Box::new(Type::String)),
                ],
                self.std_result(Type::Int, Type::String, span),
            ),
            "std_process_output" => (
                vec![
                    Type::String,
                    Type::Array(Box::new(Type::String)),
                ],
                self.std_result(Type::String, Type::String, span),
            ),
            "std_net_tcp_listen" | "std_net_tcp_connect" | "std_net_udp_bind" => (
                vec![Type::String],
                self.std_result(Type::Int, Type::String, span),
            ),
            "std_net_resolve" => (
                vec![Type::String],
                self.std_result(Type::String, Type::String, span),
            ),
            "std_net_tcp_accept" => (vec![Type::Int], self.std_option(Type::Int, span)),
            "std_net_tcp_send" | "std_net_udp_send" => {
                let params = if sname == "std_net_tcp_send" {
                    vec![Type::Int, Type::String]
                } else {
                    vec![Type::Int, Type::String, Type::String]
                };
                (params, self.std_result(Type::Int, Type::String, span))
            }
            "std_net_tcp_recv" | "std_net_udp_recv" => (
                vec![Type::Int, Type::Int],
                self.std_result(Type::String, Type::String, span),
            ),
            "std_net_tcp_close" | "std_net_udp_close" => (vec![Type::Int], Type::Unit),
            "std_net_tcp_addr" => (vec![Type::Int], Type::String),
            "std_sync_mutex_new" | "std_sync_atomic_new" => (vec![Type::Int], Type::Int),
            "std_sync_mutex_get" | "std_sync_atomic_load" => (vec![Type::Int], Type::Int),
            "std_sync_mutex_set" | "std_sync_atomic_store" => {
                (vec![Type::Int, Type::Int], Type::Unit)
            }
            "std_sync_mutex_add" | "std_sync_atomic_add" | "std_sync_atomic_sub" => {
                (vec![Type::Int, Type::Int], Type::Int)
            }
            "std_sync_atomic_cas" => (vec![Type::Int, Type::Int, Type::Int], Type::Bool),
            "std_sync_atomic_bool_new" => (vec![Type::Bool], Type::Int),
            "std_sync_atomic_bool_load" => (vec![Type::Int], Type::Bool),
            "std_sync_atomic_bool_store" => (vec![Type::Int, Type::Bool], Type::Unit),
            "std_sync_rwlock_new" => (vec![Type::Int], Type::Int),
            "std_sync_rwlock_get" => (vec![Type::Int], Type::Int),
            "std_sync_rwlock_set" => (vec![Type::Int, Type::Int], Type::Unit),
            "std_sync_rwlock_add" => (vec![Type::Int, Type::Int], Type::Int),
            "std_sync_semaphore_new" => (vec![Type::Int], Type::Int),
            "std_sync_semaphore_acquire" | "std_sync_semaphore_release" => {
                (vec![Type::Int], Type::Unit)
            }
            "std_sync_semaphore_try_acquire" => (vec![Type::Int], Type::Bool),
            "std_sync_semaphore_available" => (vec![Type::Int], Type::Int),
            "std_sync_barrier_new" => (vec![Type::Int], Type::Int),
            "std_sync_barrier_wait" => (vec![Type::Int], Type::Unit),
            "std_task_pool_new" => (vec![Type::Int], Type::Int),
            "std_task_pool_submit" => (
                vec![
                    Type::Int,
                    Type::Fn { params: vec![], ret: Box::new(Type::Unit) },
                ],
                Type::Bool,
            ),
            "std_task_pool_wait" | "std_task_pool_shutdown" => (vec![Type::Int], Type::Unit),
            other => {
                self.diags.push(diag(format!("unknown standard-library builtin `{other}`"), span));
                (vec![], Type::Unit)
            }
        };
        if args.len() != params.len() {
            self.diags.push(diag(
                format!(
                    "`{sname}` expects {} argument{}, found {}",
                    params.len(),
                    if params.len() == 1 { "" } else { "s" },
                    args.len()
                ),
                span,
            ));
        } else {
            for (i, (arg, param)) in args.iter().zip(params.iter()).enumerate() {
                if !self.infer.unify(param, &arg.ty) {
                    self.diags.push(diag(
                        format!(
                            "mismatched types in argument {} of `{sname}`: expected `{}`, found `{}`",
                            i + 1,
                            self.infer.concrete(param),
                            self.infer.concrete(&arg.ty)
                        ),
                        arg.span,
                    ));
                }
            }
        }
        ret
    }

    fn check_value_block(&mut self, block: &Block) -> (TypedBlock, TypedExpr) {
        self.scopes.push(HashMap::new());
        let stmts = block.stmts.iter().map(|s| self.check_stmt(s)).collect();
        let value = match &block.tail {
            Some(e) => self.check_expr(e),
            None => self.typed(TypedExprKind::Unit, Type::Unit, block.span),
        };
        self.scopes.pop();
        (TypedBlock { stmts, span: block.span }, value)
    }

    fn check_if_expr(&mut self, ie: &IfExpr) -> TypedExpr {
        let cond = self.check_expr(&ie.cond);
        self.expect_bool(cond.ty.clone(), cond.span, "`if` condition");
        let (then_block, then_value) = self.check_value_block(&ie.then_block);
        let (else_block, else_value) = match &ie.else_branch {
            Some(ElseExprBranch::Block(b)) => self.check_value_block(b),
            Some(ElseExprBranch::If(inner)) => {
                let e = self.check_if_expr(inner);
                (
                    TypedBlock { stmts: Vec::new(), span: inner.span },
                    e,
                )
            }
            None => (
                TypedBlock { stmts: Vec::new(), span: ie.span },
                self.typed(TypedExprKind::Unit, Type::Unit, ie.span),
            ),
        };
        if !self.infer.unify(&then_value.ty, &else_value.ty) {
            self.diags.push(diag(
                format!(
                    "mismatched types in `if` branches: expected `{}`, found `{}`",
                    self.infer.concrete(&then_value.ty),
                    self.infer.concrete(&else_value.ty)
                ),
                ie.span,
            ));
        }
        let ty = then_value.ty.clone();
        self.typed(
            TypedExprKind::If {
                cond: Box::new(cond),
                then_block,
                then_value: Box::new(then_value),
                else_block,
                else_value: Box::new(else_value),
            },
            ty,
            ie.span,
        )
    }

    fn check_closure(
        &mut self,
        params: &[Param],
        ret: &Option<TypeExpr>,
        body: &Block,
        span: Span,
    ) -> TypedExpr {
        self.frames.push(CaptureFrame { captures: Vec::new(), seen: HashSet::new() });
        self.scopes.push(HashMap::new());
        let mut typed_params = Vec::new();
        let mut param_tys = Vec::new();
        for p in params {
            if self.scopes.last().unwrap().contains_key(&p.name) {
                self.diags.push(diag(
                    format!("duplicate parameter `{}` in closure", p.name),
                    p.span,
                ));
            }
            let pty = self.resolve_type_expr(&p.ty, &HashMap::new(), self.current_self.clone());
            let id = self.fresh_id();
            self.scopes.last_mut().unwrap().insert(
                p.name.clone(),
                LocalInfo {
                    id,
                    name: p.name.clone(),
                    ty: pty.clone(),
                    mutable: false,
                    frame_depth: self.frames.len(),
                },
            );
            typed_params.push(TypedParam { id, name: p.name.clone(), ty: pty.clone(), span: p.span });
            param_tys.push(pty);
        }

        let fresh_ret = self.infer.fresh();
        let prev_ret = std::mem::replace(&mut self.ret_ty, fresh_ret);
        let mut annotated_ok = false;
        let mut annotated_ty = Type::Unit;
        if let Some(te) = ret {
            let before = self.diags.len();
            let resolved = self.resolve_type_expr(te, &HashMap::new(), self.current_self.clone());
            if self.diags.len() == before {
                self.ret_ty = resolved.clone();
                annotated_ok = true;
                annotated_ty = resolved;
            }
        } else if !body_has_return(body) {
            self.ret_ty = Type::Unit;
        }

        let typed_body = self.check_block(body);
        let closure_ret = self.ret_ty.clone();
        if annotated_ok {
            let concrete = self.infer.concrete(&annotated_ty);
            if concrete != Type::Unit && !block_returns(body) {
                self.diags.push(diag(
                    format!(
                        "closure with return type `{}` may finish without returning a value",
                        concrete
                    ),
                    span,
                ));
            }
        }
        self.ret_ty = prev_ret;
        self.scopes.pop();
        let frame = self.frames.pop().unwrap();
        let captures = frame.captures;
        for cap in &captures {
            if matches!(self.infer.concrete(&cap.ty), Type::Task(_)) {
                self.diags.push(
                    diag(
                        "a `Task` value cannot be captured by a closure",
                        span,
                    )
                    .with_help("await or detach the task in the owning function; pass a `Channel` handle to move results out"),
                );
            }
        }
        let fn_ty =
            Type::Fn { params: param_tys, ret: Box::new(closure_ret.clone()) };
        self.typed(
            TypedExprKind::Closure {
                params: typed_params,
                ret: closure_ret,
                body: typed_body,
                captures,
            },
            fn_ty,
            span,
        )
    }
}

fn builtin_of(name: &str) -> Option<Builtin> {
    if let Some(id) = std_builtin_index(name) {
        return Some(Builtin::Std(id));
    }
    Some(match name {
        "print" => Builtin::Print,
        "print_debug" => Builtin::PrintDebug,
        "len" => Builtin::Len,
        "push" => Builtin::Push,
        "spawn" => Builtin::Spawn,
        "await" => Builtin::Await,
        "channel" => Builtin::Channel,
        "send" => Builtin::Send,
        "recv" => Builtin::Recv,
        "close" => Builtin::Close,
        "try_send" => Builtin::TrySend,
        "try_recv" => Builtin::TryRecv,
        "channel_bounded" => Builtin::ChannelBounded,
        "send_timeout" => Builtin::SendTimeout,
        "recv_timeout" => Builtin::RecvTimeout,
        "cancel" => Builtin::Cancel,
        "is_cancelled" => Builtin::IsCancelled,
        "is_finished" => Builtin::IsFinished,
        "await_timeout" => Builtin::AwaitTimeout,
        "detach" => Builtin::Detach,
        "scope_new" => Builtin::ScopeNew,
        "scope_attach" => Builtin::ScopeAttach,
        "scope_wait" => Builtin::ScopeWait,
        "scope_cancel" => Builtin::ScopeCancel,
        "str" => Builtin::Str,
        "to_int" => Builtin::ToInt,
        "to_float" => Builtin::ToFloat,
        "parse_int" => Builtin::ParseInt,
        "parse_float" => Builtin::ParseFloat,
        "format_float" => Builtin::FormatFloat,
        "assert" => Builtin::Assert,
        "clone" => Builtin::Clone,
        _ => return None,
    })
}

fn place_root_name(kind: &TypedExprKind) -> Option<String> {
    match kind {
        TypedExprKind::Local { name, .. } => Some(name.clone()),
        TypedExprKind::Field { base, .. } => place_root_name(&base.kind),
        TypedExprKind::Index { base, .. } => place_root_name(&base.kind),
        _ => None,
    }
}

fn place_root_name_expr(expr: &Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::Var { name, .. } => Some(name.clone()),
        ExprKind::Field { base, .. } => place_root_name_expr(base),
        ExprKind::Index { base, .. } => place_root_name_expr(base),
        _ => None,
    }
}

fn has_type_var(t: &Type) -> bool {
    match t {
        Type::Var(_) => true,
        Type::Array(e) | Type::Channel(e) | Type::Task(e) => has_type_var(e),
        Type::Struct(_, args) | Type::Enum(_, args) => args.iter().any(has_type_var),
        Type::Fn { params, ret } => params.iter().any(has_type_var) || has_type_var(ret),
        _ => false,
    }
}

fn arity_message(name: &str, min: usize, max: usize, found: usize) -> String {
    if min == max {
        format!(
            "function `{name}` expects {min} argument{}, found {found}",
            if min == 1 { "" } else { "s" }
        )
    } else {
        format!("function `{name}` expects {min} to {max} arguments, found {found}")
    }
}

fn overload_method_name(op: BinOp) -> Option<&'static str> {
    Some(match op {
        BinOp::Add => "add",
        BinOp::Sub => "sub",
        BinOp::Mul => "mul",
        BinOp::Div => "div",
        BinOp::Rem => "rem",
        BinOp::Eq | BinOp::Ne => "eq",
        BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge => "lt",
        BinOp::And | BinOp::Or => return None,
    })
}

// ----- return-path analysis ------------------------------------------------

fn block_returns(block: &Block) -> bool {
    block.stmts.iter().any(stmt_returns)
}

fn stmt_returns(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Return { .. } => true,
        Stmt::If(if_stmt) => if_returns(if_stmt),
        // `loop` only leaves through `return` when it has no direct `break`.
        Stmt::Loop { body, .. } => body_has_return(body) && !block_has_break(body),
        Stmt::Match { arms, .. } => {
            !arms.is_empty() && arms.iter().all(|a| block_returns(&a.body))
        }
        _ => false,
    }
}

/// True when this block contains a `break` that belongs to the enclosing loop
/// (breaks inside nested loops are ignored).
fn block_has_break(block: &Block) -> bool {
    block.stmts.iter().any(stmt_has_break)
}

fn stmt_has_break(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Break { .. } => true,
        Stmt::If(if_stmt) => if_has_break(if_stmt),
        Stmt::Match { arms, .. } => arms.iter().any(|a| block_has_break(&a.body)),
        _ => false,
    }
}

fn if_has_break(if_stmt: &IfStmt) -> bool {
    if block_has_break(&if_stmt.then_block) {
        return true;
    }
    match &if_stmt.else_branch {
        Some(ElseBranch::Block(block)) => block_has_break(block),
        Some(ElseBranch::If(inner)) => if_has_break(inner),
        None => false,
    }
}

fn if_returns(if_stmt: &IfStmt) -> bool {
    let else_returns = match &if_stmt.else_branch {
        Some(ElseBranch::Block(block)) => block_returns(block),
        Some(ElseBranch::If(inner)) => if_returns(inner),
        None => false,
    };
    else_returns && block_returns(&if_stmt.then_block)
}

fn body_has_return(block: &Block) -> bool {
    block.stmts.iter().any(stmt_has_return)
}

fn stmt_has_return(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Return { .. } => true,
        Stmt::If(if_stmt) => if_has_return(if_stmt),
        Stmt::While { body, .. } => body_has_return(body),
        Stmt::Match { arms, .. } => arms.iter().any(|a| body_has_return(&a.body)),
        _ => false,
    }
}

fn if_has_return(if_stmt: &IfStmt) -> bool {
    if body_has_return(&if_stmt.then_block) {
        return true;
    }
    match &if_stmt.else_branch {
        Some(ElseBranch::Block(block)) => body_has_return(block),
        Some(ElseBranch::If(inner)) => if_has_return(inner),
        None => false,
    }
}

fn type_to_expr(t: &Type, span: Span) -> TypeExpr {
    match t {
        Type::Array(e) => TypeExpr {
            name: "Array".to_string(),
            args: vec![type_to_expr(e, span)],
            ret: None,
            span,
        },
        Type::Struct(n, args) | Type::Enum(n, args) => TypeExpr {
            name: n.clone(),
            args: args.iter().map(|a| type_to_expr(a, span)).collect(),
            ret: None,
            span,
        },
        Type::Fn { params, ret } => TypeExpr {
            name: "Fn".to_string(),
            args: params.iter().map(|p| type_to_expr(p, span)).collect(),
            ret: Some(Box::new(type_to_expr(ret, span))),
            span,
        },
        Type::Channel(e) | Type::Task(e) => TypeExpr {
            name: if matches!(t, Type::Channel(_)) { "Channel" } else { "Task" }.to_string(),
            args: vec![type_to_expr(e, span)],
            ret: None,
            span,
        },
        other => TypeExpr::plain(other.name(), span),
    }
}

fn subst_type_expr(te: &TypeExpr, map: &HashMap<String, Type>) -> TypeExpr {
    if te.args.is_empty() && te.ret.is_none() {
        if let Some(t) = map.get(&te.name) {
            return type_to_expr(t, te.span);
        }
    }
    TypeExpr {
        name: te.name.clone(),
        args: te.args.iter().map(|a| subst_type_expr(a, map)).collect(),
        ret: te.ret.as_ref().map(|r| Box::new(subst_type_expr(r, map))),
        span: te.span,
    }
}

fn subst_block(block: &Block, map: &HashMap<String, Type>) -> Block {
    Block {
        stmts: block.stmts.iter().map(|s| subst_stmt(s, map)).collect(),
        tail: block.tail.as_ref().map(|e| Box::new(subst_expr(e, map))),
        span: block.span,
    }
}

fn subst_stmt(stmt: &Stmt, map: &HashMap<String, Type>) -> Stmt {
    match stmt {
        Stmt::Let { mutable, name, name_span, ty, value, span } => Stmt::Let {
            mutable: *mutable,
            name: name.clone(),
            name_span: *name_span,
            ty: ty.as_ref().map(|t| subst_type_expr(t, map)),
            value: subst_expr(value, map),
            span: *span,
        },
        Stmt::LetTuple { mutable, names, name_spans, ty, value, span } => Stmt::LetTuple {
            mutable: *mutable,
            names: names.clone(),
            name_spans: name_spans.clone(),
            ty: ty.as_ref().map(|t| subst_type_expr(t, map)),
            value: subst_expr(value, map),
            span: *span,
        },
        Stmt::Return { value, span } => Stmt::Return {
            value: value.as_ref().map(|v| subst_expr(v, map)),
            span: *span,
        },
        Stmt::If(s) => Stmt::If(subst_if(s, map)),
        Stmt::While { cond, body, span } => Stmt::While {
            cond: subst_expr(cond, map),
            body: subst_block(body, map),
            span: *span,
        },
        Stmt::Loop { body, span } => Stmt::Loop {
            body: subst_block(body, map),
            span: *span,
        },
        Stmt::For { var, var_span, iter, body, span } => Stmt::For {
            var: var.clone(),
            var_span: *var_span,
            iter: match iter {
                ForIter::Range { start, end } => ForIter::Range {
                    start: subst_expr(start, map),
                    end: subst_expr(end, map),
                },
                ForIter::Array(a) => ForIter::Array(subst_expr(a, map)),
            },
            body: subst_block(body, map),
            span: *span,
        },
        Stmt::Break { span } => Stmt::Break { span: *span },
        Stmt::Continue { span } => Stmt::Continue { span: *span },
        Stmt::Match { scrutinee, arms, span } => Stmt::Match {
            scrutinee: subst_expr(scrutinee, map),
            arms: arms
                .iter()
                .map(|a| MatchArm {
                    pattern: a.pattern.clone(),
                    body: subst_block(&a.body, map),
                    span: a.span,
                })
                .collect(),
            span: *span,
        },
        Stmt::Assign { target, value, span } => Stmt::Assign {
            target: subst_expr(target, map),
            value: subst_expr(value, map),
            span: *span,
        },
        Stmt::Expr(e) => Stmt::Expr(subst_expr(e, map)),
    }
}

fn subst_if(s: &IfStmt, map: &HashMap<String, Type>) -> IfStmt {
    IfStmt {
        cond: subst_expr(&s.cond, map),
        then_block: subst_block(&s.then_block, map),
        else_branch: s.else_branch.as_ref().map(|b| match b {
            ElseBranch::Block(blk) => ElseBranch::Block(subst_block(blk, map)),
            ElseBranch::If(inner) => ElseBranch::If(Box::new(subst_if(inner, map))),
        }),
        span: s.span,
    }
}

fn subst_expr(expr: &Expr, map: &HashMap<String, Type>) -> Expr {
    let kind = match &expr.kind {
        ExprKind::Int(v) => ExprKind::Int(*v),
        ExprKind::Float(v) => ExprKind::Float(*v),
        ExprKind::Str(v) => ExprKind::Str(v.clone()),
        ExprKind::Bool(v) => ExprKind::Bool(*v),
        ExprKind::Var { name, type_args } => ExprKind::Var {
            name: name.clone(),
            type_args: type_args.iter().map(|t| subst_type_expr(t, map)).collect(),
        },
        ExprKind::Call { name, name_span, args, type_args } => ExprKind::Call {
            name: name.clone(),
            name_span: *name_span,
            args: args.iter().map(|a| subst_expr(a, map)).collect(),
            type_args: type_args.iter().map(|t| subst_type_expr(t, map)).collect(),
        },
        ExprKind::Array(elems) => {
            ExprKind::Array(elems.iter().map(|e| subst_expr(e, map)).collect())
        }
        ExprKind::Tuple(elems) => {
            ExprKind::Tuple(elems.iter().map(|e| subst_expr(e, map)).collect())
        }
        ExprKind::StructLit { name, name_span, fields } => ExprKind::StructLit {
            name: name.clone(),
            name_span: *name_span,
            fields: fields
                .iter()
                .map(|f| StructLitField {
                    name: f.name.clone(),
                    name_span: f.name_span,
                    value: subst_expr(&f.value, map),
                })
                .collect(),
        },
        ExprKind::Field { base, name, name_span } => ExprKind::Field {
            base: Box::new(subst_expr(base, map)),
            name: name.clone(),
            name_span: *name_span,
        },
        ExprKind::Index { base, index } => ExprKind::Index {
            base: Box::new(subst_expr(base, map)),
            index: Box::new(subst_expr(index, map)),
        },
        ExprKind::MethodCall { receiver, name, name_span, args } => ExprKind::MethodCall {
            receiver: Box::new(subst_expr(receiver, map)),
            name: name.clone(),
            name_span: *name_span,
            args: args.iter().map(|a| subst_expr(a, map)).collect(),
        },
        ExprKind::Closure { params, ret, body } => ExprKind::Closure {
            params: params
                .iter()
                .map(|p| Param {
                    name: p.name.clone(),
                    name_span: p.name_span,
                    ty: subst_type_expr(&p.ty, map),
                    default: p.default.as_ref().map(|d| subst_expr(d, map)),
                    span: p.span,
                })
                .collect(),
            ret: ret.as_ref().map(|r| subst_type_expr(r, map)),
            body: subst_block(body, map),
        },
        ExprKind::Unary { op, operand } => ExprKind::Unary {
            op: *op,
            operand: Box::new(subst_expr(operand, map)),
        },
        ExprKind::Binary { op, lhs, rhs } => ExprKind::Binary {
            op: *op,
            lhs: Box::new(subst_expr(lhs, map)),
            rhs: Box::new(subst_expr(rhs, map)),
        },
        ExprKind::Try { base } => ExprKind::Try {
            base: Box::new(subst_expr(base, map)),
        },
        ExprKind::If(ie) => ExprKind::If(Box::new(subst_if_expr(ie, map))),
    };
    Expr { kind, span: expr.span }
}

fn subst_if_expr(ie: &IfExpr, map: &HashMap<String, Type>) -> IfExpr {
    IfExpr {
        cond: Box::new(subst_expr(&ie.cond, map)),
        then_block: subst_block(&ie.then_block, map),
        else_branch: ie.else_branch.as_ref().map(|b| match b {
            ElseExprBranch::Block(blk) => ElseExprBranch::Block(subst_block(blk, map)),
            ElseExprBranch::If(inner) => ElseExprBranch::If(Box::new(subst_if_expr(inner, map))),
        }),
        span: ie.span,
    }
}

// ----- concrete-type finalization -------------------------------------------

struct Finalizer<'a> {
    infer: &'a Infer,
    used: Vec<Type>,
}

impl<'a> Finalizer<'a> {
    fn ty(&mut self, t: &mut Type) -> Type {
        let c = self.infer.concrete(t);
        *t = c.clone();
        self.used.push(c.clone());
        c
    }

    fn finalize_fn(&mut self, f: &mut TypedFn) {
        self.ty(&mut f.ret);
        for p in &mut f.params {
            self.ty(&mut p.ty);
        }
        self.finalize_block(&mut f.body);
    }

    fn finalize_block(&mut self, b: &mut TypedBlock) {
        for s in &mut b.stmts {
            self.finalize_stmt(s);
        }
    }

    fn finalize_stmt(&mut self, s: &mut TypedStmt) {
        match s {
            TypedStmt::Let { value, .. } => self.finalize_expr(value),
            TypedStmt::LetTuple { value, .. } => self.finalize_expr(value),
            TypedStmt::Return { value, .. } => {
                if let Some(v) = value {
                    self.finalize_expr(v);
                }
            }
            TypedStmt::If(i) => self.finalize_if(i),
            TypedStmt::While { cond, body, .. } => {
                self.finalize_expr(cond);
                self.finalize_block(body);
            }
            TypedStmt::Loop { body, .. } => self.finalize_block(body),
            TypedStmt::For { iter, body, .. } => {
                match iter {
                    TypedForIter::Range { start, end } => {
                        self.finalize_expr(start);
                        self.finalize_expr(end);
                    }
                    TypedForIter::Array(a) => self.finalize_expr(a),
                }
                self.finalize_block(body);
            }
            TypedStmt::Break { .. } | TypedStmt::Continue { .. } => {}
            TypedStmt::Match { scrutinee, arms, .. } => {
                self.finalize_expr(scrutinee);
                for arm in arms {
                    self.finalize_pattern(&mut arm.pattern);
                    self.finalize_block(&mut arm.body);
                }
            }
            TypedStmt::Assign { target, value, .. } => {
                match target {
                    AssignTarget::Local { .. } => {}
                    AssignTarget::Field { base, .. } => self.finalize_expr(base),
                    AssignTarget::Index { base, index } => {
                        self.finalize_expr(base);
                        self.finalize_expr(index);
                    }
                }
                self.finalize_expr(value);
            }
            TypedStmt::Expr(e) => self.finalize_expr(e),
        }
    }

    fn finalize_if(&mut self, i: &mut TypedIf) {
        self.finalize_expr(&mut i.cond);
        self.finalize_block(&mut i.then_block);
        match &mut i.else_branch {
            Some(TypedElse::Block(b)) => self.finalize_block(b),
            Some(TypedElse::If(inner)) => self.finalize_if(inner),
            None => {}
        }
    }

    fn finalize_pattern(&mut self, p: &mut TypedPattern) {
        let ty = self.ty(&mut p.ty);
        if let TypedPatternKind::Variant { enum_name, fields, .. } = &mut p.kind {
            if let Type::Enum(_, _) = &ty {
                *enum_name = ty.mangled_name();
            }
            for f in fields {
                self.finalize_pattern(f);
            }
        }
        if let TypedPatternKind::Tuple(fields) = &mut p.kind {
            for f in fields {
                self.finalize_pattern(f);
            }
        }
    }

    fn finalize_expr(&mut self, e: &mut TypedExpr) {
        let ty = self.ty(&mut e.ty);
        match &mut e.kind {
            TypedExprKind::Int(_)
            | TypedExprKind::Float(_)
            | TypedExprKind::Str(_)
            | TypedExprKind::Bool(_)
            | TypedExprKind::Unit
            | TypedExprKind::Local { .. }
            | TypedExprKind::FnRef(_) => {}
            TypedExprKind::Closure { params, ret, body, captures } => {
                for p in params {
                    self.ty(&mut p.ty);
                }
                self.ty(ret);
                for c in captures {
                    self.ty(&mut c.ty);
                }
                self.finalize_block(body);
            }
            TypedExprKind::Call { args, .. } => {
                for a in args {
                    self.finalize_expr(a);
                }
            }
            TypedExprKind::Array(elems) => {
                for el in elems {
                    self.finalize_expr(el);
                }
            }
            TypedExprKind::Tuple(elems) => {
                for el in elems {
                    self.finalize_expr(el);
                }
            }
            TypedExprKind::StructLit { name, fields } => {
                if let Type::Struct(_, _) = &ty {
                    *name = ty.mangled_name();
                }
                for f in fields {
                    self.finalize_expr(&mut f.value);
                }
            }
            TypedExprKind::EnumLit { enum_name, fields, .. } => {
                if let Type::Enum(_, _) = &ty {
                    *enum_name = ty.mangled_name();
                }
                for f in fields {
                    self.finalize_expr(f);
                }
            }
            TypedExprKind::Field { base, .. } => self.finalize_expr(base),
            TypedExprKind::Index { base, index } => {
                self.finalize_expr(base);
                self.finalize_expr(index);
            }
            TypedExprKind::Borrow(inner) => self.finalize_expr(inner),
            TypedExprKind::Try { base, ret_ty } => {
                self.ty(ret_ty);
                self.finalize_expr(base);
            }
            TypedExprKind::If { cond, then_block, then_value, else_block, else_value } => {
                self.finalize_expr(cond);
                self.finalize_block(then_block);
                self.finalize_expr(then_value);
                self.finalize_block(else_block);
                self.finalize_expr(else_value);
            }
            TypedExprKind::Unary { operand, .. } => self.finalize_expr(operand),
            TypedExprKind::Binary { lhs, rhs, .. } => {
                self.finalize_expr(lhs);
                self.finalize_expr(rhs);
            }
        }
    }
}

impl Checker {
    /// Instantiate concrete generic structs/enums and their field types that
    /// were referenced only after finalization (e.g. inferred generic calls).
    fn ensure_referenced(&mut self, used: &[Type]) {
        let mut work: VecDeque<Type> = used.iter().cloned().collect();
        let mut seen_structs: HashSet<String> = HashSet::new();
        let mut seen_enums: HashSet<String> = HashSet::new();
        while let Some(ty) = work.pop_front() {
            let mname = ty.mangled_name();
            match ty {
                Type::Array(e) | Type::Channel(e) | Type::Task(e) => work.push_back(*e),
                Type::Fn { params, ret } => {
                    for p in params {
                        work.push_back(p);
                    }
                    work.push_back(*ret);
                }
                Type::Struct(name, args) => {
                    for a in &args {
                        work.push_back(a.clone());
                    }
                    if !seen_structs.insert(mname.clone()) {
                        continue;
                    }
                    let Some(decl) = self.structs_src.get(&name) else { continue };
                    if decl.generics.len() != args.len() {
                        continue;
                    }
                    if !self.instantiated_structs.contains_key(&mname) {
                        self.ensure_struct(&name, args, Span::default());
                    }
                    if let Some(s) = self.instantiated_structs.get(&mname).cloned() {
                        for f in s.fields {
                            work.push_back(f.ty);
                        }
                    }
                }
                Type::Enum(name, args) => {
                    for a in &args {
                        work.push_back(a.clone());
                    }
                    if !seen_enums.insert(mname.clone()) {
                        continue;
                    }
                    let Some(decl) = self.enums_src.get(&name) else { continue };
                    if decl.generics.len() != args.len() {
                        continue;
                    }
                    if !self.instantiated_enums.contains_key(&mname) {
                        self.ensure_enum(&name, args, Span::default());
                    }
                    if let Some(e) = self.instantiated_enums.get(&mname).cloned() {
                        for v in e.variants {
                            for f in v.fields {
                                work.push_back(f);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ember_parser::parse;

    fn check_src(src: &str) -> Result<TypedProgram, Vec<Diagnostic>> {
        let program = parse(src).expect("parse failed");
        check(&program)
    }

    fn errors(src: &str) -> Vec<String> {
        check_src(src)
            .expect_err("expected type errors")
            .into_iter()
            .map(|d| d.message)
            .collect()
    }

    fn assert_error(src: &str, needle: &str) {
        let errs = errors(src);
        assert!(
            errs.iter().any(|e| e.contains(needle)),
            "expected error containing {needle:?}, got {errs:?}"
        );
    }

    #[test]
    fn checks_hello_example() {
        let src = r#"
fn greet(name: String) -> String {
    return "Hello, " + name
}

fn main() {
    let user = "Developer"
    print(greet(user))
}
"#;
        let typed = check_src(src).unwrap();
        assert_eq!(typed.fns.len(), 2);
        assert_eq!(typed.fns[0].ret, Type::String);
        let main = &typed.fns[1];
        assert_eq!(main.ret, Type::Unit);
        match &main.body.stmts[1] {
            TypedStmt::Expr(e) => {
                assert_eq!(e.ty, Type::Unit);
                match &e.kind {
                    TypedExprKind::Call { callee: Callee::Builtin(Builtin::Print), args } => {
                        assert_eq!(args[0].ty, Type::String);
                        match &args[0].kind {
                            TypedExprKind::Call { callee: Callee::User(name), .. } => assert_eq!(name, "greet"),
                            other => panic!("unexpected arg: {other:?}"),
                        }
                    }
                    other => panic!("unexpected expr: {other:?}"),
                }
            }
            other => panic!("unexpected stmt: {other:?}"),
        }
    }

    #[test]
    fn infers_types_without_annotations() {
        let typed = check_src(
            "fn main() {\n    let a = 1 + 2\n    var b = 1.5\n    b = b * 2.0\n    let c = a < 4\n    let s = \"x\" + \"y\"\n    print(b)\n    print(c)\n    print(s)\n}",
        )
        .unwrap();
        let stmts = &typed.fns[0].body.stmts;
        let ty_of = |i: usize| match &stmts[i] {
            TypedStmt::Let { value, .. } => value.ty.clone(),
            other => panic!("unexpected stmt {other:?}"),
        };
        assert_eq!(ty_of(0), Type::Int);
        assert_eq!(ty_of(1), Type::Float);
        assert_eq!(ty_of(3), Type::Bool);
        assert_eq!(ty_of(4), Type::String);
    }

    #[test]
    fn recursion_and_forward_references_work() {
        let typed = check_src(
            "fn main() {\n    print(even(4))\n}\nfn even(n: Int) -> Bool {\n    if n == 0 {\n        return true\n    }\n    return odd(n - 1)\n}\nfn odd(n: Int) -> Bool {\n    if n == 0 {\n        return false\n    }\n    return even(n - 1)\n}",
        )
        .unwrap();
        assert_eq!(typed.fns.len(), 3);
    }

    #[test]
    fn reports_undefined_variable() {
        assert_error("fn main() {\n    print(missing)\n}", "undefined variable `missing`");
    }

    #[test]
    fn reports_undefined_function() {
        assert_error("fn main() {\n    nope()\n}", "undefined function `nope`");
    }

    #[test]
    fn reports_unknown_type() {
        assert_error("fn main() {\n    let x: Widget = 1\n    print(x)\n}", "unknown type `Widget`");
    }

    #[test]
    fn reports_return_type_mismatch() {
        assert_error("fn f() -> Int {\n    return \"no\"\n}\nfn main() {}", "mismatched types in return: expected `Int`, found `String`");
    }

    #[test]
    fn reports_missing_return_value() {
        assert_error("fn f() -> Int {\n    return\n}\nfn main() {}", "mismatched types in return: expected `Int`, found `Unit`");
    }

    #[test]
    fn reports_missing_return_path() {
        assert_error("fn f(c: Bool) -> Int {\n    if c {\n        return 1\n    }\n}\nfn main() {}", "may finish without returning a value");
    }

    #[test]
    fn accepts_return_path_with_else() {
        let res = check_src("fn f(c: Bool) -> Int {\n    if c {\n        return 1\n    } else {\n        return 2\n    }\n}\nfn main() {}");
        let res = res.unwrap_or_else(|d| panic!("{d:?}"));
        assert_eq!(res.fns.len(), 2);
    }

    #[test]
    fn reports_let_annotation_mismatch() {
        assert_error("fn main() {\n    let x: Int = \"a\"\n    print(x)\n}", "mismatched types in `let x`: expected `Int`, found `String`");
    }

    #[test]
    fn reports_argument_type_mismatch() {
        assert_error(
            "fn f(n: Int) {}\nfn main() {\n    f(\"a\")\n}",
            "mismatched types in argument 1 of `f`: expected `Int`, found `String`",
        );
    }

    #[test]
    fn reports_argument_count_mismatch() {
        assert_error("fn f(n: Int) {}\nfn main() {\n    f(1, 2)\n}", "function `f` expects 1 argument, found 2");
    }

    #[test]
    fn reports_print_without_args() {
        assert_error("fn main() {\n    print()\n}", "`print` expects 1 argument, found 0");
    }

    #[test]
    fn reports_print_of_unit() {
        assert_error("fn nothing() {}\nfn main() {\n    print(nothing())\n}", "`print` cannot print a `Unit` value");
    }

    #[test]
    fn reports_condition_not_bool() {
        assert_error("fn main() {\n    if 1 {\n        print(1)\n    }\n}", "`if` condition must be `Bool`, found `Int`");
        assert_error("fn main() {\n    while 1 {\n        print(1)\n    }\n}", "`while` condition must be `Bool`, found `Int`");
    }

    #[test]
    fn reports_mixed_operand_types() {
        assert_error("fn main() {\n    print(1 + \"a\")\n}", "mismatched operand types for `+`: `Int` and `String`");
        assert_error("fn main() {\n    print(1 == true)\n}", "mismatched operand types for `==`: `Int` and `Bool`");
    }

    #[test]
    fn reports_undefined_operator_for_type() {
        assert_error("fn main() {\n    print(\"a\" - \"b\")\n}", "operator `-` is not defined for `String`");
        assert_error("fn main() {\n    print(\"a\" % \"b\")\n}", "operator `%` is not defined for `String`");
        assert_error("fn main() {\n    print(!1)\n}", "operand of `!` must be `Bool`, found `Int`");
        assert_error("fn main() {\n    print(-true)\n}", "unary `-` expects `Int` or `Float`, found `Bool`");
    }

    #[test]
    fn reports_immutable_assignment() {
        assert_error("fn main() {\n    let x = 1\n    x = 2\n}", "cannot assign to immutable variable `x`; declare it with `var`");
    }

    #[test]
    fn reports_assignment_type_mismatch() {
        assert_error("fn main() {\n    var x = 1\n    x = \"a\"\n}", "mismatched types in assignment to `x`: expected `Int`, found `String`");
    }

    #[test]
    fn reports_invalid_assignment_target() {
        assert_error("fn main() {\n    1 = 2\n}", "invalid assignment target");
    }

    #[test]
    fn reports_missing_main() {
        let errs = errors("fn helper() {}");
        assert!(errs.iter().any(|m| m == "missing `main` function"), "{errs:?}");
    }

    #[test]
    fn reports_bad_main_signature() {
        assert_error("fn main(x: Int) {\n    print(x)\n}", "`main` must not take parameters");
        assert_error("fn main() -> Int {\n    return 0\n}", "`main` must return `Unit`, found `Int`");
    }

    #[test]
    fn reports_duplicate_function_and_param() {
        assert_error("fn f() {}\nfn f() {}\nfn main() {}", "duplicate function `f`");
        assert_error("fn f(a: Int, a: Int) {}\nfn main() {}", "duplicate parameter `a` in function `f`");
    }

    #[test]
    fn reports_redefined_print() {
        assert_error("fn print() {}\nfn main() {}", "cannot redefine builtin function `print`");
    }

    #[test]
    fn shadowing_is_allowed() {
        check_src("fn main() {\n    let x = 1\n    let x = \"now a string\"\n    print(x)\n}").unwrap();
    }

    #[test]
    fn reports_void_call_used_as_value() {
        assert_error("fn nothing() {}\nfn main() {\n    let x = nothing() + 1\n    print(x)\n}", "mismatched operand types for `+`: `Unit` and `Int`");
    }

    // ----- composite types --------------------------------------------------

    #[test]
    fn structs_literals_fields_and_assignment() {
        let typed = check_src(
            r#"
struct Point {
    x: Int,
    y: Int,
}

fn main() {
    var p = Point { x: 1, y: 2 }
    p.x = p.x + 5
    let q = Point { y: p.y, x: 3 }
    print(p.x + q.y)
}
"#,
        )
        .unwrap();
        assert_eq!(typed.structs.len(), 1);
        assert_eq!(typed.structs[0].name, "Point");
        assert_eq!(typed.structs[0].fields.len(), 2);
        let stmts = &typed.fns[0].body.stmts;
        match &stmts[0] {
            TypedStmt::Let { value, .. } => {
                assert_eq!(value.ty, Type::Struct("Point".into(), vec![]));
                assert!(matches!(&value.kind, TypedExprKind::StructLit { name, .. } if name == "Point"));
            }
            other => panic!("unexpected stmt {other:?}"),
        }
        match &stmts[1] {
            TypedStmt::Assign { target: AssignTarget::Field { name, .. }, .. } => assert_eq!(name, "x"),
            other => panic!("unexpected stmt {other:?}"),
        }
    }

    #[test]
    fn struct_errors() {
        assert_error(
            "struct Point { x: Int }\nfn main() {\n    let p = Point { x: 1, y: 2 }\n}",
            "no field `y` on struct `Point`",
        );
        assert_error(
            "struct Point { x: Int, y: Int }\nfn main() {\n    let p = Point { x: 1 }\n}",
            "missing field `y` in struct literal of `Point`",
        );
        assert_error(
            "struct Point { x: Int }\nfn main() {\n    let p = Point { x: \"a\" }\n}",
            "mismatched types in field `x` of `Point`: expected `Int`, found `String`",
        );
        assert_error(
            "struct Point { x: Int }\nfn main() {\n    let p = Point { x: 1 }\n    print(p.z)\n}",
            "no field `z` on struct `Point`",
        );
        assert_error(
            "struct Point { x: Int }\nfn main() {\n    let p = Point { x: 1 }\n    print(p.x.y)\n}",
            "cannot access field `y` on type `Int`",
        );
        assert_error(
            "fn main() {\n    let p = Nope { x: 1 }\n}",
            "unknown struct `Nope`",
        );
        assert_error(
            "struct S { a: S }\nfn main() {}",
            "recursive struct `S` is not supported",
        );
        assert_error(
            "struct S { a: Int }\nstruct S { b: Int }\nfn main() {}",
            "duplicate struct `S`",
        );
    }

    #[test]
    fn enums_and_match() {
        let typed = check_src(
            r#"
enum Color {
    Red,
    Green,
}

enum Opt {
    Some(Int),
    None,
}

fn describe(c: Color) -> Int {
    match c {
        Red => {
            return 1
        }
        Green => {
            return 2
        }
    }
}

fn unwrap_or(o: Opt, fallback: Int) -> Int {
    match o {
        Some(v) => {
            return v
        }
        None => {
            return fallback
        }
    }
}

fn main() {
    print(describe(Red))
    print(unwrap_or(Some(5), 0))
    print(unwrap_or(None, 7))
}
"#,
        )
        .unwrap();
        assert_eq!(typed.enums.len(), 2);
        let enums: Vec<&TypedEnum> = typed.enums.iter().collect();
        let opt = enums.iter().find(|e| e.name == "Opt").unwrap();
        assert_eq!(opt.variants.len(), 2);
        assert_eq!(opt.variants[0].fields, vec![Type::Int]);
        assert!(matches!(typed.fns[0].body.stmts[0], TypedStmt::Match { .. }));
        match &typed.fns[1].body.stmts[0] {
            TypedStmt::Match { arms, .. } => match &arms[0].pattern.kind {
                TypedPatternKind::Variant { enum_name, variant, fields } => {
                    assert_eq!(enum_name, "Opt");
                    assert_eq!(variant, "Some");
                    assert!(matches!(fields[0].kind, TypedPatternKind::Binding { .. }));
                }
                other => panic!("unexpected pattern {other:?}"),
            },
            other => panic!("unexpected stmt {other:?}"),
        }
    }

    #[test]
    fn enum_errors() {
        assert_error(
            "enum Opt { Some(Int), None }\nfn main() {\n    print(Some(\"a\"))\n}",
            "mismatched types in argument 1 of `Opt::Some`: expected `Int`, found `String`",
        );
        assert_error(
            "enum Opt { Some(Int), None }\nfn main() {\n    print(Some(1, 2))\n}",
            "enum variant `Opt::Some` expects 1 argument, found 2",
        );
        assert_error(
            "enum Opt { Some(Int), None }\nfn main() {\n    let o = Some(1)\n    match o {\n        Some(v) => {\n            print(v)\n        }\n        Missing => {\n            print(0)\n        }\n    }\n}",
            "unknown enum variant `Missing`",
        );
        assert_error(
            "enum Opt { Some(Int), None }\nfn main() {\n    let o = Some(1)\n    match o {\n        Some(v) => {\n            print(v)\n        }\n        None(w) => {\n            print(w)\n        }\n    }\n}",
            "enum variant `Opt::None` expects 0 arguments, found 1",
        );
        assert_error(
            "enum A { X }\nenum B { Y }\nfn main() {\n    let a = X\n    match a {\n        Y => {\n            print(1)\n        }\n    }\n}",
            "mismatched types in match pattern: expected `A`, found `B`",
        );
        assert_error("enum S { Loop(S) }\nfn main() {}", "recursive enum `S` is not supported");
        assert_error("enum E { A }\nenum E { B }\nfn main() {}", "duplicate enum `E`");
    }

    #[test]
    fn arrays_len_push_index_assignment() {
        let typed = check_src(
            r#"
fn main() {
    var xs = [1, 2, 3]
    push(xs, 4)
    xs[0] = xs[1] + xs[2]
    print(len(xs))
    print(xs[0])
    let ys: [Int] = [4, 5]
    print(len(ys))
}
"#,
        )
        .unwrap();
        let stmts = &typed.fns[0].body.stmts;
        match &stmts[0] {
            TypedStmt::Let { value, .. } => {
                assert_eq!(value.ty, Type::Array(Box::new(Type::Int)));
            }
            other => panic!("unexpected {other:?}"),
        }
        match &stmts[2] {
            TypedStmt::Assign { target: AssignTarget::Index { .. }, .. } => {}
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn array_errors() {
        assert_error(
            "fn main() {\n    let xs = [1, \"a\"]\n}",
            "mismatched types in array element",
        );
        assert_error(
            "fn main() {\n    let xs = [1]\n    push(xs, 2)\n}",
            "cannot push to immutable variable `xs`; declare it with `var`",
        );
        assert_error(
            "fn main() {\n    let xs = [1]\n    push(xs, \"a\")\n}",
            "mismatched types in `push`: expected `Int`, found `String`",
        );
        assert_error(
            "fn main() {\n    var x = 1\n    push(x, 2)\n}",
            "`push` expects an array as its first argument, found `Int`",
        );
        assert_error(
            "fn main() {\n    push([1], 2)\n}",
            "`push` expects a variable as its first argument",
        );
        assert_error(
            "fn main() {\n    let xs = [1]\n    print(xs[\"a\"])\n}",
            "array index must be `Int`, found `String`",
        );
        assert_error(
            "fn main() {\n    let x = 1\n    print(x[0])\n}",
            "cannot index type `Int`",
        );
        assert_error(
            "fn main() {\n    print(len(1))\n}",
            "`len` expects an array or string, found `Int`",
        );
        assert_error(
            "fn main() {\n    var xs = [1]\n    xs[0] = \"a\"\n}",
            "mismatched types in array assignment: expected `Int`, found `String`",
        );
    }

    // ----- closures and modules ---------------------------------------------

    #[test]
    fn closures_infer_and_capture() {
        let typed = check_src(
            r#"
fn apply(f: fn(Int) -> Int, x: Int) -> Int {
    return f(x)
}

fn main() {
    let double = |x: Int| -> Int {
        return x * 2
    }
    print(double(21))
    let base = 10
    let add_base = |x: Int| -> Int {
        return x + base
    }
    print(add_base(5))
    let nested = |x: Int| -> Int {
        let inner = || -> Int {
            return x + base
        }
        return inner()
    }
    print(nested(1))
    print(apply(double, 4))
    let bump = |x: Int| {
        return x + 1
    }
    print(bump(1))
}
"#,
        )
        .unwrap();
        match &typed.fns[1].body.stmts[0] {
            TypedStmt::Let { value, .. } => match &value.kind {
                TypedExprKind::Closure { captures, ret, .. } => {
                    assert!(captures.is_empty());
                    assert_eq!(*ret, Type::Int);
                }
                other => panic!("unexpected {other:?}"),
            },
            other => panic!("unexpected {other:?}"),
        }
        match &typed.fns[1].body.stmts[3] {
            TypedStmt::Let { value, .. } => match &value.kind {
                TypedExprKind::Closure { captures, .. } => {
                    assert_eq!(captures.len(), 1);
                    assert_eq!(captures[0].name, "base");
                }
                other => panic!("unexpected {other:?}"),
            },
            other => panic!("unexpected {other:?}"),
        }
        match &typed.fns[1].body.stmts[5] {
            TypedStmt::Let { value, .. } => match &value.kind {
                TypedExprKind::Closure { captures, .. } => {
                    let names: Vec<&str> = captures.iter().map(|c| c.name.as_str()).collect();
                    assert_eq!(names, vec!["base"]);
                }
                other => panic!("unexpected {other:?}"),
            },
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn closure_errors() {
        assert_error(
            "fn main() {\n    let f = |x: Int| -> Int {\n        return x\n    }\n    print(f(1, 2))\n}",
            "function `f` expects 1 argument, found 2",
        );
        assert_error(
            "fn main() {\n    let f = |x: Int| -> Int {\n        return x\n    }\n    print(f(\"a\"))\n}",
            "mismatched types in argument 1 of `f`: expected `Int`, found `String`",
        );
        assert_error(
            "fn main() {\n    let f = |x: Int| -> Int {\n        print(x)\n    }\n}",
            "closure with return type `Int` may finish without returning a value",
        );
        assert_error(
            "fn main() {\n    let x = 1\n    let f = |x: Int, x: Int| -> Int {\n        return x\n    }\n}",
            "duplicate parameter `x` in closure",
        );
        assert_error(
            "fn main() {\n    let x = 1\n    let f = || -> Int {\n        x = 2\n        return x\n    }\n}",
            "cannot assign to captured variable `x`",
        );
        assert_error(
            "fn main() {\n    let x = 1\n    print(x(1))\n}",
            "`x` is not a function (found `Int`)",
        );
    }

    // ----- generics, traits and operator overloading -------------------------

    #[test]
    fn generic_functions_monomorphize_per_call_site() {
        let typed = check_src(
            r#"
fn id<T>(x: T) -> T {
    return x
}

fn first<T>(xs: [T]) -> T {
    return xs[0]
}

fn main() {
    print(id(1))
    print(id("two"))
    print(first([3, 4]))
    print(first(["a", "b"]))
}
"#,
        )
        .unwrap();
        let names: Vec<&str> = typed.fns.iter().map(|f| f.name.as_str()).collect();
        let ids: Vec<&&str> = names.iter().filter(|n| n.starts_with("id__")).collect();
        assert_eq!(ids.len(), 2, "{names:?}");
        assert!(names.contains(&"id__Int"), "{names:?}");
        assert!(names.contains(&"id__String"), "{names:?}");
        assert!(names.contains(&"first__Int"), "{names:?}");
        assert!(names.contains(&"first__String"), "{names:?}");
        let id_int = typed.fns.iter().find(|f| f.name == "id__Int").unwrap();
        assert_eq!(id_int.params[0].ty, Type::Int);
        assert_eq!(id_int.ret, Type::Int);
    }

    #[test]
    fn generic_structs_and_enums() {
        let _typed = check_src(
            r#"
struct Box<T> {
    value: T,
}

enum Opt<T> {
    Some(T),
    None,
}

fn wrap<T>(x: T) -> Box<T> {
    return Box { value: x }
}

fn unwrap_or<T>(o: Opt<T>, fallback: T) -> T {
    match o {
        Some(v) => {
            return v
        }
        None => {
            return fallback
        }
    }
}

fn main() {
    let b = wrap("hi")
    print(b.value)
    let bi = Box { value: 42 }
    print(bi.value)
    let o: Opt<String> = Some("yes")
    print(unwrap_or(o, "no"))
    let n: Opt<Int> = None
    print(unwrap_or(n, 0))
}
"#,
        )
        .unwrap();
    }

    #[test]
    fn generic_errors() {
        assert_error(
            "fn id<T>(x: T) -> T {\n    return x\n}\nfn main() {\n    let f = id\n}",
            "generic function `id` cannot be used as a value",
        );
        assert_error(
            "struct Box<T> { value: T }\nfn main() {\n    let b: Box<Int, Int> = Box { value: 1 }\n}",
            "struct `Box` expects 1 type argument, found 2",
        );
        assert_error(
            "enum Opt<T> { Some(T), None }\nfn main() {\n    let o: Opt<Int, Int> = None\n}",
            "enum `Opt` expects 1 type argument, found 2",
        );
        assert_error(
            "struct Node<T> { next: Node<T> }\nfn main() {}",
            "recursive struct `Node` is not supported",
        );
        assert_error(
            "fn first<T>(xs: [T]) -> T {\n    return xs[0]\n}\nfn main() {\n    print(first(1))\n}",
            "mismatched types in argument 1 of `first`",
        );
    }

    #[test]
    fn traits_impls_methods_and_operator_overloading() {
        let typed = check_src(
            r#"
trait Add {
    fn add(self, other: Self) -> Self
}

trait Eq {
    fn eq(self, other: Self) -> Bool
}

struct Vec2 {
    x: Int,
    y: Int,
}

impl Add for Vec2 {
    fn add(self, other: Vec2) -> Vec2 {
        return Vec2 { x: self.x + other.x, y: self.y + other.y }
    }
}

impl Eq for Vec2 {
    fn eq(self, other: Vec2) -> Bool {
        return self.x == other.x && self.y == other.y
    }
}

impl Vec2 {
    fn sum(self) -> Int {
        return self.x + self.y
    }
}

fn main() {
    let a = Vec2 { x: 1, y: 2 }
    let b = Vec2 { x: 3, y: 4 }
    let c = a + b
    print(c.sum())
    print(a == b)
    print(c == Vec2 { x: 4, y: 6 })
}
"#,
        )
        .unwrap();
        let names: Vec<&str> = typed.fns.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"Vec2::add"), "{names:?}");
        assert!(names.contains(&"Vec2::eq"), "{names:?}");
        assert!(names.contains(&"Vec2::sum"), "{names:?}");
        let sum = typed.fns.iter().find(|f| f.name == "Vec2::sum").unwrap();
        assert_eq!(sum.params.len(), 1);
        assert_eq!(sum.params[0].ty, Type::Struct("Vec2".into(), vec![]));
        let main = typed.fns.iter().find(|f| f.name == "main").unwrap();
        match &main.body.stmts[2] {
            TypedStmt::Let { value, .. } => {
                assert_eq!(value.ty, Type::Struct("Vec2".into(), vec![]));
                match &value.kind {
                    TypedExprKind::Call { callee: Callee::User(name), args } => {
                        assert_eq!(name, "Vec2::add");
                        assert_eq!(args.len(), 2);
                        assert!(matches!(args[0].kind, TypedExprKind::Borrow(_)));
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn trait_and_method_errors() {
        assert_error(
            "struct S { x: Int }\nimpl Nope for S {\n    fn f(self) -> Int {\n        return self.x\n    }\n}\nfn main() {}",
            "unknown trait `Nope`",
        );
        assert_error(
            "struct S { x: Int }\nimpl S {\n    fn f(self) -> Int {\n        return self.x\n    }\n    fn f(self) -> Int {\n        return self.x\n    }\n}\nfn main() {}",
            "duplicate method `f` on `S`",
        );
        assert_error(
            "struct S { x: Int }\nfn main() {\n    let s = S { x: 1 }\n    print(s.missing())\n}",
            "no method `missing` for type `S`",
        );
        assert_error(
            "struct S { x: Int }\nimpl S {\n    fn get(self) -> Int {\n        return self.x\n    }\n}\nfn main() {\n    let s = S { x: 1 }\n    print(s.get(1))\n}",
            "method `get` expects 0 arguments, found 1",
        );
        assert_error(
            "fn main() {\n    let x = 1\n    print(x.missing())\n}",
            "no method `missing` for type `Int`",
        );
    }

    #[test]
    fn overloaded_operator_signature_errors() {
        assert_error(
            "struct S { x: Int }\nimpl Add for S {\n    fn add(self) -> S {\n        return self\n    }\n}\nfn main() {\n    let a = S { x: 1 }\n    let b = S { x: 2 }\n    let c = a + b\n}",
            "operator `+` method `add` expects 2 parameters, found 1",
        );
        assert_error(
            "struct S { x: Int }\nimpl Eq for S {\n    fn eq(self, other: S) -> Int {\n        return self.x\n    }\n}\nfn main() {\n    let a = S { x: 1 }\n    let b = S { x: 2 }\n    print(a == b)\n}",
            "operator `==` method `eq` must return `Bool`, found `Int`",
        );
        assert_error(
            "struct S { x: Int }\nfn main() {\n    let a = S { x: 1 }\n    let b = S { x: 2 }\n    print(a + b)\n}",
            "operator `+` is not defined for `S`",
        );
    }

    // ----- concurrency -------------------------------------------------------

    #[test]
    fn spawn_and_await_types() {
        let typed = check_src(
            r#"
fn work(n: Int) -> Int {
    return n * 2
}

fn main() {
    let t = spawn(work, 21)
    print(await(t))
}
"#,
        )
        .unwrap();
        match &typed.fns[1].body.stmts[0] {
            TypedStmt::Let { value, .. } => {
                assert_eq!(value.ty, Type::Task(Box::new(Type::Int)));
                assert!(matches!(
                    &value.kind,
                    TypedExprKind::Call { callee: Callee::Builtin(Builtin::Spawn), args } if args.len() == 2
                ));
            }
            other => panic!("unexpected {other:?}"),
        }
        match &typed.fns[1].body.stmts[1] {
            TypedStmt::Expr(e) => match &e.kind {
                TypedExprKind::Call { callee: Callee::Builtin(Builtin::Print), args } => {
                    assert_eq!(args[0].ty, Type::Int);
                    assert!(matches!(
                        args[0].kind,
                        TypedExprKind::Call { callee: Callee::Builtin(Builtin::Await), .. }
                    ));
                }
                other => panic!("unexpected {other:?}"),
            },
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn channels_send_recv_types() {
        let typed = check_src(
            r#"
fn main() {
    let ch = channel()
    let t = spawn(|| -> Int {
        send(ch, 7)
        return 0
    })
    let _ = await(t)
    let got = recv(ch)
    print(got)
    let sc = channel()
    send(sc, "hello")
    print(recv(sc))
}
"#,
        )
        .unwrap();
        match &typed.fns[0].body.stmts[0] {
            TypedStmt::Let { value, .. } => assert_eq!(value.ty, Type::Channel(Box::new(Type::Int))),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn concurrency_errors() {
        assert_error(
            "fn main() {\n    print(await(1))\n}",
            "`await` expects a `Task`, found `Int`",
        );
        assert_error(
            "fn main() {\n    let t = spawn(1)\n}",
            "`spawn` expects a function as its first argument, found `Int`",
        );
        assert_error(
            "fn f(a: Int, b: Int) -> Int {\n    return a + b\n}\nfn main() {\n    let t = spawn(f, 1)\n}",
            "function passed to `spawn` expects 2 arguments, found 1",
        );
        assert_error(
            "fn f(s: String) -> Int {\n    return 1\n}\nfn main() {\n    let t = spawn(f, 1)\n}",
            "mismatched types in argument 1 of `spawn`: expected `String`, found `Int`",
        );
        assert_error(
            "fn main() {\n    send(1, 2)\n}",
            "`send` expects a `Channel` as its first argument, found `Int`",
        );
        assert_error(
            "fn main() {\n    let ch = channel()\n    send(ch, \"a\")\n    send(ch, 1)\n}",
            "mismatched types in `send`: expected `String`, found `Int`",
        );
        assert_error(
            "fn main() {\n    print(recv(1))\n}",
            "`recv` expects a `Channel`, found `Int`",
        );
        assert_error(
            "fn main() {\n    print(channel(1))\n}",
            "`channel` expects 0 arguments, found 1",
        );
    }
}

