//! Unification over Ember [`Type`]s. Inference variables are `Type::Var`.

use ember_ast::Type;

#[derive(Default, Clone)]
pub(crate) struct Infer {
    vars: Vec<Option<Type>>,
}

impl Infer {
    pub(crate) fn fresh(&mut self) -> Type {
        let id = self.vars.len() as u32;
        self.vars.push(None);
        Type::Var(id)
    }

    /// Follow variable links until a non-variable or an unbound variable.
    pub(crate) fn resolve(&self, t: &Type) -> Type {
        let mut cur = t.clone();
        while let Type::Var(id) = cur {
            match &self.vars[id as usize] {
                Some(next) => cur = next.clone(),
                None => return Type::Var(id),
            }
        }
        cur
    }

    fn occurs(&self, id: u32, t: &Type) -> bool {
        match self.resolve(t) {
            Type::Var(other) => other == id,
            Type::Array(e) | Type::Channel(e) | Type::Task(e) => self.occurs(id, &e),
            Type::Struct(_, args) | Type::Enum(_, args) => {
                args.iter().any(|a| self.occurs(id, a))
            }
            Type::Fn { params, ret } => {
                params.iter().any(|p| self.occurs(id, p)) || self.occurs(id, &ret)
            }
            _ => false,
        }
    }

    pub(crate) fn unify(&mut self, a: &Type, b: &Type) -> bool {
        let a = self.resolve(a);
        let b = self.resolve(b);
        match (a, b) {
            (Type::Var(x), Type::Var(y)) if x == y => true,
            (Type::Var(x), t) => {
                if self.occurs(x, &t) {
                    false
                } else {
                    self.vars[x as usize] = Some(t);
                    true
                }
            }
            (t, Type::Var(y)) => {
                if self.occurs(y, &t) {
                    false
                } else {
                    self.vars[y as usize] = Some(t);
                    true
                }
            }
            (Type::Array(x), Type::Array(y))
            | (Type::Channel(x), Type::Channel(y))
            | (Type::Task(x), Type::Task(y)) => self.unify(&x, &y),
            (Type::Struct(n1, a1), Type::Struct(n2, a2))
            | (Type::Enum(n1, a1), Type::Enum(n2, a2)) => {
                n1 == n2
                    && a1.len() == a2.len()
                    && a1.iter().zip(a2.iter()).all(|(x, y)| self.unify(x, y))
            }
            (
                Type::Fn { params: p1, ret: r1 },
                Type::Fn { params: p2, ret: r2 },
            ) => {
                p1.len() == p2.len()
                    && p1.iter().zip(p2.iter()).all(|(x, y)| self.unify(x, y))
                    && self.unify(&r1, &r2)
            }
            (x, y) => x == y,
        }
    }

    /// Replace every remaining inference variable with `Int`, recursively.
    pub(crate) fn concrete(&self, t: &Type) -> Type {
        match self.resolve(t) {
            Type::Var(_) => Type::Int,
            Type::Array(e) => Type::Array(Box::new(self.concrete(&e))),
            Type::Channel(e) => Type::Channel(Box::new(self.concrete(&e))),
            Type::Task(e) => Type::Task(Box::new(self.concrete(&e))),
            Type::Struct(n, args) => {
                Type::Struct(n, args.iter().map(|a| self.concrete(a)).collect())
            }
            Type::Enum(n, args) => {
                Type::Enum(n, args.iter().map(|a| self.concrete(a)).collect())
            }
            Type::Fn { params, ret } => Type::Fn {
                params: params.iter().map(|p| self.concrete(p)).collect(),
                ret: Box::new(self.concrete(&ret)),
            },
            other => other,
        }
    }
}
