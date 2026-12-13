//! A deliberately small, total fragment. Interpret both ASTs locally, never
//! execute a repository-provided "oracle". Any unsupported expression, type
//! conversion, attribute or possibly overflowing operation cancels the proof.
use super::*;
use quote::ToTokens;
use syn::{Expr, ItemFn, Pat, Stmt, spanned::Spanned};

#[derive(Debug, Serialize)]
pub(super) struct Proof {
    pub checked: usize,
    pub differences: Vec<i16>,
    pub equivalent: bool,
    pub excluded_by: Vec<String>,
}

pub(super) fn analyze(entry: &Entry, owner: &ItemFn, site: &Site, facts: &[Fact]) -> Option<Proof> {
    let ty = entry.single()?;
    if !matches!(ty, "i8" | "u8") || entry.result != "bool" || owner.block.stmts.len() > 16 {
        return None;
    }
    // Replacing && with || (or vice versa) may re-associate a chain.
    // Do not reason from the old tree if operator precedence can change.
    if matches!(site.before.as_str(), "&&" | "||") {
        let tokens = owner.block.to_token_stream().to_string();
        if tokens.matches("&&").count() + tokens.matches("||").count() != 1 {
            return None;
        }
    }
    let mut differences = vec![];
    for input in binding::range(ty)? {
        let eval = |edit| evaluate(owner, &entry.parameters[0].0, input, ty, edit);
        if eval(None)? != eval(Some(site))? {
            differences.push(input as i16);
        }
    }
    let excluded_by = exclusions(&differences, facts);
    Some(Proof {
        checked: 256,
        equivalent: differences.is_empty() || !excluded_by.is_empty(),
        differences,
        excluded_by,
    })
}

fn exclusions(differences: &[i16], facts: &[Fact]) -> Vec<String> {
    if differences == [0]
        && !facts
            .iter()
            .any(|f| !f.rule.matches(&[Value::from(0)]).is_empty())
    {
        facts
            .iter()
            .filter(|f| f.rule == Rule::ExcludeZero && f.trusted())
            .map(|f| f.id.clone())
            .collect()
    } else {
        vec![]
    }
}

#[derive(Clone, Copy)]
enum Scalar {
    Number(i128, bool),
    Truth(bool),
}

struct Interpreter<'a> {
    vars: BTreeMap<String, Scalar>,
    edit: Option<&'a Site>,
    unsigned: bool,
    steps: u8,
}

fn evaluate(owner: &ItemFn, name: &str, x: i128, ty: &str, edit: Option<&Site>) -> Option<bool> {
    let mut env = Interpreter {
        vars: BTreeMap::from([(name.into(), Scalar::Number(x, false))]),
        edit,
        unsigned: ty == "u8",
        steps: 64,
    };
    let (last, bindings) = owner.block.stmts.split_last()?;
    for stmt in bindings {
        let Stmt::Local(local) = stmt else {
            return None;
        };
        let Pat::Ident(ident) = &local.pat else {
            return None;
        };
        let init = local.init.as_ref()?;
        if !local.attrs.is_empty() || init.diverge.is_some() || ident.subpat.is_some() {
            return None;
        }
        let value = env.expr(&init.expr)?;
        env.vars.insert(ident.ident.to_string(), value);
    }
    let Stmt::Expr(result, None) = last else {
        return None;
    };
    let Scalar::Truth(out) = env.expr(result)? else {
        return None;
    };
    env.edit.is_none().then_some(out)
}

impl Interpreter<'_> {
    fn expr(&mut self, e: &Expr) -> Option<Scalar> {
        self.steps = self.steps.checked_sub(1)?;
        match e {
            Expr::Paren(p) if p.attrs.is_empty() => self.expr(&p.expr),
            Expr::Path(p) if p.attrs.is_empty() => {
                self.vars.get(&p.path.get_ident()?.to_string()).copied()
            }
            Expr::Binary(b) if b.attrs.is_empty() => self.binary(b),
            Expr::Call(c) if c.attrs.is_empty() && self.unsigned => self.widen(c),
            _ => binding::integer(&rules::literal(e)?).map(|n| Scalar::Number(n, false)),
        }
    }

    fn widen(&mut self, c: &syn::ExprCall) -> Option<Scalar> {
        if c.func.to_token_stream().to_string() != "u16 :: from" || c.args.len() != 1 {
            return None;
        }
        let Scalar::Number(n, false) = self.expr(c.args.first()?)? else {
            return None;
        };
        u8::try_from(n).ok().map(|_| Scalar::Number(n, true))
    }

    fn operator(&mut self, b: &syn::ExprBinary) -> Option<String> {
        let mut op = b.op.to_token_stream().to_string();
        if let Some(site) = self.edit
            && b.op.span().byte_range().start == site.edit().start
        {
            if op != site.before {
                return None;
            }
            op = site.after.clone();
            self.edit = None;
        }
        Some(op)
    }

    fn binary(&mut self, b: &syn::ExprBinary) -> Option<Scalar> {
        let op = self.operator(b)?;
        let pair = (self.expr(&b.left)?, self.expr(&b.right)?);
        match pair {
            (Scalar::Number(a, wa), Scalar::Number(b, wb)) => self.numbers(a, b, wa || wb, &op),
            (Scalar::Truth(a), Scalar::Truth(b)) => Some(Scalar::Truth(match op.as_str() {
                "&&" => a && b,
                "||" => a || b,
                _ => return None,
            })),
            _ => None,
        }
    }

    fn numbers(&self, a: i128, b: i128, wide: bool, op: &str) -> Option<Scalar> {
        let yes = match op {
            "==" => a == b,
            "!=" => a != b,
            ">" => a > b,
            ">=" => a >= b,
            "<" => a < b,
            "<=" => a <= b,
            _ => return self.arithmetic(a, b, wide, op),
        };
        Some(Scalar::Truth(yes))
    }

    fn arithmetic(&self, a: i128, b: i128, wide: bool, op: &str) -> Option<Scalar> {
        if !self.unsigned {
            return None;
        }
        let n = match op {
            "%" => a.checked_rem(b)?,
            "&" => a & b,
            "*" => a.checked_mul(b)?,
            _ => return None,
        };
        let max = if wide { u16::MAX } else { u8::MAX.into() };
        (0..=i128::from(max))
            .contains(&n)
            .then_some(Scalar::Number(n, wide))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn evaluate_body(body: &str, ty: &str, number: i128) -> Option<bool> {
        let f = syn::parse_str::<ItemFn>(&format!("fn f(x:{ty})->bool{{{body}}}")).unwrap();
        evaluate(&f, "x", number, ty, None)
    }

    #[test]
    fn checked_expression_subset_does_not_execute_source_or_guess_unknown_operations() {
        assert_eq!(evaluate_body("u16::from(x)*2<=15", "u8", 255), Some(false));
        assert_eq!(
            evaluate_body("let r=x%2; let b=x&1; (r==1)&&(b!=0)", "u8", 3),
            Some(true)
        );
        assert_eq!(evaluate_body("x>=0", "i8", -1), Some(false));
        for body in [
            "x*2<=15",
            "log(x)>0",
            "x%0==0",
            "{println!();true}",
            "x+1==0",
            "let y=side_effect();x>0",
        ] {
            assert_eq!(evaluate_body(body, "u8", 255), None, "{body}");
        }
    }
}
