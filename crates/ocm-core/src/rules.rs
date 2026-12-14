//! CAFD coding-rule helpers ported from `ocm/rules.py`.
//!
//! Rules are XPath 1.0 boolean expressions over the vehicle FP (Fahrzeugprofil):
//! - `boolean(//cat[@val<"128"][crit[@val=N]])` — crit N present in any category < 128
//! - `boolean(//cat[@val="C"][crit[@val OP N]])` — category C (e.g. 255 build date YYMM,
//!   128 cylinders, 129 displacement) compared to N
//! - `boolean(//standardFA[substring(@fabricCode|@colourCode,a,b)="X"])` — paint / upholstery
//! combined with `and` / `or` / `not(...)` / `true()` / `false()`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;

use regex::Regex;

/// Sentinel rule for a `condParam` without any per-series rule (constant value).
pub const FIXED: &str = "__fixed__";

/// Maximum number of distinct atoms for exact Quine-McCluskey minimisation.
pub const MAX_MIN_VARS: usize = 8;

/// Vehicle-class categories (fixed by type key / build date).
/// Everything else (SA, HO-/E-words, country SAs) is what you change by editing the FA,
/// so it stays symbolic during context simplification.
pub const FIXED_CATS: &[i64] = &[
    0, 1, 4, 7, 11, 12, 13, 17, 19, 21, 23, 25, 28, 34, 35, 38, 39, 128, 129, 255,
];

#[derive(Debug, Clone)]
pub struct RuleCrit {
    pub cat: i64,
    pub short: String,
}

pub type CritMap = HashMap<i64, RuleCrit>;
pub type FpMap = HashMap<i64, HashSet<i64>>;
pub type FaAttrs = HashMap<String, String>;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Expr {
    Bool(bool),
    Crit(i64),
    Cat(i64, String, i64),
    Fa(String, usize, usize, String),
    Not(Box<Expr>),
    And(Vec<Expr>),
    Or(Vec<Expr>),
}

fn crit_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"boolean\(//cat\[@val<"128"\]\[crit\[@val=([0-9]+)\]\]\)"#).unwrap()
    })
}

fn cat_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"boolean\(//cat\[@val="([0-9]+)"\]\[crit\[@val(>=|<=|=|<|>)([0-9]+)\]\]\)"#)
            .unwrap()
    })
}

fn fa_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"boolean\(//standardFA\[substring\(@(fabricCode|colourCode),([0-9]+),([0-9]+)\)="([^"]*)"\]\)"#,
        )
        .unwrap()
    })
}

fn not_open_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\bnot\(").unwrap())
}

fn and_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+and\s+").unwrap())
}

fn or_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+or\s+").unwrap())
}

fn neg_atom_paren_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"!\(([^()\s&|]+)\)").unwrap())
}

fn atom_paren_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\(([^()\s&|]+)\)").unwrap())
}

fn tok_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(concat!(
            r#"\A\s*("#,
            r#"boolean\(//cat\[@val<"128"\]\[crit\[@val=[0-9]+\]\]\)|"#,
            r#"boolean\(//cat\[@val="[0-9]+"\]\[crit\[@val(?:>=|<=|=|<|>)[0-9]+\]\]\)|"#,
            r#"boolean\(//standardFA\[substring\(@\w+,[0-9]+,[0-9]+\)="[^"]*"\]\)|"#,
            r#"not\(|\(|\)|\band\b|\bor\b|true\(\)|false\(\))"#,
        ))
        .unwrap()
    })
}

/// All criterion numbers referenced by `CRIT_RE` in `raw` (in order, preserving duplicates).
pub fn crit_refs(raw: Option<&str>) -> Vec<i64> {
    let Some(s) = raw else {
        return Vec::new();
    };
    if s.is_empty() || s == FIXED {
        return Vec::new();
    }
    crit_re()
        .captures_iter(s)
        .filter_map(|c| c[1].parse::<i64>().ok())
        .collect()
}

fn format_disp(n: i64) -> String {
    if (0..1_000_000).contains(&n) {
        if n % 10 == 0 {
            format!("{}", n / 10)
        } else {
            format!("{}.{}", n / 10, n % 10)
        }
    } else {
        let v = n as f64 / 10.0;
        format!("{v}")
    }
}

fn cat_text(cat: i64, op: &str, n: i64) -> String {
    if cat == 255 && n >= 100 {
        return format!("built{op}{:02}-{:02}", n / 100, n % 100);
    }
    if cat == 129 {
        return format!("disp{op}{}L", format_disp(n));
    }
    match cat {
        255 => format!("built{op}{n}"),
        128 => format!("cyl{op}{n}"),
        _ => format!("cat{cat}{op}{n}"),
    }
}

fn fa_text(attr: &str, a: usize, b: usize, val: &str) -> String {
    let full = match attr {
        "fabricCode" | "colourCode" => 4,
        _ => 0,
    };
    let name = match attr {
        "fabricCode" => "upholstery",
        "colourCode" => "paint",
        other => other,
    };
    if a == 1 && b >= full {
        format!("{name}={val}")
    } else if a == 1 {
        format!("{name}^={val}")
    } else {
        format!("{name}[{a}:{b}]={val}")
    }
}

/// Returns `true` iff parentheses in `s` are balanced.
pub fn balanced(s: &str) -> bool {
    let mut d: i32 = 0;
    for ch in s.chars() {
        if ch == '(' {
            d += 1;
        } else if ch == ')' {
            d -= 1;
            if d < 0 {
                return false;
            }
        }
    }
    d == 0
}

/// Compact human-readable boolean expression over option codes.
pub fn readable(raw: Option<&str>, crits: &CritMap) -> Option<String> {
    let raw = raw?;
    if raw == FIXED {
        return Some("fixed".to_string());
    }
    let trimmed = raw.trim();
    match trimmed {
        "" => return Some(String::new()),
        "true()" => return Some("always".to_string()),
        "false()" => return Some("never".to_string()),
        _ => {}
    }

    let r = crit_re().replace_all(trimmed, |caps: &regex::Captures| {
        let num_str = &caps[1];
        if let Ok(n) = num_str.parse::<i64>() {
            if let Some(c) = crits.get(&n) {
                return c.short.clone();
            }
        }
        format!("#{num_str}")
    });
    let r = cat_re().replace_all(&r, |caps: &regex::Captures| {
        let cat = caps[1].parse::<i64>().unwrap_or(0);
        let op = &caps[2];
        let n = caps[3].parse::<i64>().unwrap_or(0);
        cat_text(cat, op, n)
    });
    let r = fa_re().replace_all(&r, |caps: &regex::Captures| {
        let attr = &caps[1];
        let a = caps[2].parse::<usize>().unwrap_or(0);
        let b = caps[3].parse::<usize>().unwrap_or(0);
        let val = &caps[4];
        fa_text(attr, a, b, val)
    });
    let r = not_open_re().replace_all(&r, "!(");
    let r = and_re().replace_all(&r, " & ");
    let r = or_re().replace_all(&r, " | ");
    let r = neg_atom_paren_re().replace_all(&r, "!${1}");
    let r = atom_paren_re().replace_all(&r, "${1}");

    let mut out = r.into_owned();
    while out.starts_with('(') && out.ends_with(')') && balanced(&out[1..out.len() - 1]) {
        out = out[1..out.len() - 1].to_string();
    }
    Some(out)
}

// ------------------------------------------------------------------ AST + partial evaluation

struct Parser<'a> {
    toks: Vec<&'a str>,
    i: usize,
}

impl<'a> Parser<'a> {
    fn expr(&mut self) -> Result<Expr, String> {
        let mut kids = vec![self.term()?];
        while self.i < self.toks.len() && self.toks[self.i] == "or" {
            self.i += 1;
            kids.push(self.term()?);
        }
        if kids.len() == 1 {
            Ok(kids.into_iter().next().unwrap())
        } else {
            Ok(Expr::Or(kids))
        }
    }

    fn term(&mut self) -> Result<Expr, String> {
        let mut kids = vec![self.factor()?];
        while self.i < self.toks.len() && self.toks[self.i] == "and" {
            self.i += 1;
            kids.push(self.factor()?);
        }
        if kids.len() == 1 {
            Ok(kids.into_iter().next().unwrap())
        } else {
            Ok(Expr::And(kids))
        }
    }

    fn factor(&mut self) -> Result<Expr, String> {
        if self.i >= self.toks.len() {
            return Err("unexpected end of rule".to_string());
        }
        let t = self.toks[self.i];
        self.i += 1;
        if t == "not(" || t == "(" {
            let e = self.expr()?;
            if self.toks.get(self.i).copied() != Some(")") {
                return Err("missing closing ')'".to_string());
            }
            self.i += 1;
            return Ok(if t == "not(" {
                Expr::Not(Box::new(e))
            } else {
                e
            });
        }
        if t == "true()" {
            return Ok(Expr::Bool(true));
        }
        if t == "false()" {
            return Ok(Expr::Bool(false));
        }
        if let Some(caps) = crit_re().captures(t) {
            let m = caps.get(0).unwrap();
            if m.start() == 0 && m.end() == t.len() {
                let n = caps[1]
                    .parse::<i64>()
                    .map_err(|e| format!("bad crit number: {e}"))?;
                return Ok(Expr::Crit(n));
            }
        }
        if let Some(caps) = cat_re().captures(t) {
            let m = caps.get(0).unwrap();
            if m.start() == 0 && m.end() == t.len() {
                let cat = caps[1]
                    .parse::<i64>()
                    .map_err(|e| format!("bad cat number: {e}"))?;
                let op = caps[2].to_string();
                let n = caps[3]
                    .parse::<i64>()
                    .map_err(|e| format!("bad cat value: {e}"))?;
                return Ok(Expr::Cat(cat, op, n));
            }
        }
        if let Some(caps) = fa_re().captures(t) {
            let m = caps.get(0).unwrap();
            if m.start() == 0 && m.end() == t.len() {
                let attr = caps[1].to_string();
                let a = caps[2]
                    .parse::<usize>()
                    .map_err(|e| format!("bad fa start: {e}"))?;
                let b = caps[3]
                    .parse::<usize>()
                    .map_err(|e| format!("bad fa len: {e}"))?;
                let val = caps[4].to_string();
                return Ok(Expr::Fa(attr, a, b, val));
            }
        }
        Err(format!("unexpected token: {t}"))
    }
}

/// Parse an XPath coding rule into an [`Expr`] AST.
pub fn parse(raw: &str) -> Result<Expr, String> {
    let mut toks = Vec::new();
    let mut pos = 0;
    let re = tok_re();
    while pos < raw.len() {
        let rest = &raw[pos..];
        if let Some(caps) = re.captures(rest) {
            let full = caps.get(0).unwrap();
            let tok = caps.get(1).unwrap();
            toks.push(tok.as_str());
            pos += full.end();
        } else {
            if rest.trim().is_empty() {
                break;
            }
            let preview: String = rest.chars().take(40).collect();
            return Err(format!("unparsable rule at: {preview}"));
        }
    }
    if toks.is_empty() {
        return Err("empty rule".to_string());
    }
    let mut parser = Parser { toks, i: 0 };
    let res = parser.expr()?;
    if parser.i != parser.toks.len() {
        return Err(format!(
            "unexpected trailing token: {}",
            parser.toks[parser.i]
        ));
    }
    Ok(res)
}

/// Substitute known atoms (`known(atom) -> Some(true/false)` or `None`), fold constants,
/// eliminate double negation, flatten/dedup associative ops, and apply absorption.
pub fn simplify<F: Fn(&Expr) -> Option<bool>>(node: &Expr, known: &F) -> Expr {
    match node {
        Expr::Bool(b) => Expr::Bool(*b),
        Expr::Fa(..) => node.clone(),
        Expr::Crit(_) | Expr::Cat(..) => match known(node) {
            Some(v) => Expr::Bool(v),
            None => node.clone(),
        },
        Expr::Not(inner) => {
            let x = simplify(inner, known);
            match x {
                Expr::Bool(b) => Expr::Bool(!b),
                Expr::Not(inner2) => *inner2,
                other => Expr::Not(Box::new(other)),
            }
        }
        Expr::Or(kids) | Expr::And(kids) => {
            let is_or = matches!(node, Expr::Or(_));
            let (absorb, ident) = if is_or { (true, false) } else { (false, true) };
            let mut out: Vec<Expr> = Vec::new();
            for c in kids {
                let sc = simplify(c, known);
                if sc == Expr::Bool(absorb) {
                    return Expr::Bool(absorb);
                }
                if sc == Expr::Bool(ident) {
                    continue;
                }
                match sc {
                    Expr::Or(sub) if is_or => {
                        for cc in sub {
                            if !out.contains(&cc) {
                                out.push(cc);
                            }
                        }
                    }
                    Expr::And(sub) if !is_or => {
                        for cc in sub {
                            if !out.contains(&cc) {
                                out.push(cc);
                            }
                        }
                    }
                    other => {
                        if !out.contains(&other) {
                            out.push(other);
                        }
                    }
                }
            }
            if out.is_empty() {
                return Expr::Bool(ident);
            }
            // Absorption: X | (X & Y) -> X ; X & (X | Y) -> X
            let mut kept: Vec<Expr> = Vec::with_capacity(out.len());
            for (idx, c) in out.iter().enumerate() {
                let dual_kids = match c {
                    Expr::And(sub) if is_or => Some(sub),
                    Expr::Or(sub) if !is_or => Some(sub),
                    _ => None,
                };
                if let Some(sub) = dual_kids {
                    if out
                        .iter()
                        .enumerate()
                        .any(|(j, o)| j != idx && sub.contains(o))
                    {
                        continue;
                    }
                }
                kept.push(c.clone());
            }
            if kept.is_empty() {
                return Expr::Bool(ident);
            }
            if kept.len() == 1 {
                kept.into_iter().next().unwrap()
            } else if is_or {
                Expr::Or(kept)
            } else {
                Expr::And(kept)
            }
        }
    }
}

// ------------------------------------------------------------------ exact minimisation

fn atoms_of(node: &Expr, acc: &mut Vec<Expr>) {
    match node {
        Expr::Bool(_) => {}
        Expr::Crit(_) | Expr::Cat(..) | Expr::Fa(..) => {
            if !acc.contains(node) {
                acc.push(node.clone());
            }
        }
        Expr::Not(inner) => atoms_of(inner, acc),
        Expr::And(kids) | Expr::Or(kids) => {
            for c in kids {
                atoms_of(c, acc);
            }
        }
    }
}

fn eval_ast_bits(node: &Expr, ats: &[Expr], bits: u16) -> bool {
    match node {
        Expr::Bool(b) => *b,
        Expr::Crit(_) | Expr::Cat(..) | Expr::Fa(..) => {
            let idx = ats.iter().position(|a| a == node).unwrap();
            ((bits >> idx) & 1) != 0
        }
        Expr::Not(inner) => !eval_ast_bits(inner, ats, bits),
        Expr::And(kids) => kids.iter().all(|c| eval_ast_bits(c, ats, bits)),
        Expr::Or(kids) => kids.iter().any(|c| eval_ast_bits(c, ats, bits)),
    }
}

#[inline]
fn covers(p: (u16, u16), m: u16) -> bool {
    (m & !p.1) == (p.0 & !p.1)
}

/// Quine-McCluskey two-level minimisation. Returns list of `(value, mask)` implicants.
fn qm(n: usize, ones: &[u16]) -> Vec<(u16, u16)> {
    let mut terms: BTreeSet<(u16, u16)> = ones.iter().map(|&m| (m, 0u16)).collect();
    let mut primes: BTreeSet<(u16, u16)> = BTreeSet::new();
    while !terms.is_empty() {
        let mut nxt: BTreeSet<(u16, u16)> = BTreeSet::new();
        let mut used: BTreeSet<(u16, u16)> = BTreeSet::new();
        let tl: Vec<(u16, u16)> = terms.iter().copied().collect();
        for i in 0..tl.len() {
            for j in (i + 1)..tl.len() {
                let (v1, m1) = tl[i];
                let (v2, m2) = tl[j];
                if m1 == m2 {
                    let d = v1 ^ v2;
                    if d != 0 && (d & (d - 1)) == 0 && (d & m1) == 0 {
                        nxt.insert((v1 & !d, m1 | d));
                        used.insert(tl[i]);
                        used.insert(tl[j]);
                    }
                }
            }
        }
        for t in terms {
            if !used.contains(&t) {
                primes.insert(t);
            }
        }
        terms = nxt;
    }

    // Cover: essential primes first (iterating ones in ascending order), then greedy.
    let mut uncovered: BTreeSet<u16> = ones.iter().copied().collect();
    let mut chosen: Vec<(u16, u16)> = Vec::new();
    let snapshot: Vec<u16> = uncovered.iter().copied().collect();
    for m in snapshot {
        let mut single: Option<(u16, u16)> = None;
        let mut count = 0usize;
        for &p in &primes {
            if covers(p, m) {
                single = Some(p);
                count += 1;
                if count > 1 {
                    break;
                }
            }
        }
        if count == 1 {
            let p = single.unwrap();
            if !chosen.contains(&p) {
                chosen.push(p);
            }
        }
    }
    for &p in &chosen {
        uncovered.retain(|&m| !covers(p, m));
    }

    let all_bits: u16 = ((1u32 << n) - 1) as u16;
    while !uncovered.is_empty() {
        let mut best: Option<((isize, isize), (u16, u16))> = None;
        for &p in &primes {
            let cov = uncovered.iter().filter(|&&m| covers(p, m)).count() as isize;
            let lits = (!p.1 & all_bits).count_ones() as isize;
            let score = (cov, -lits);
            if best.map_or(true, |(bs, _)| score > bs) {
                best = Some((score, p));
            }
        }
        let p = best.unwrap().1;
        chosen.push(p);
        uncovered.retain(|&m| !covers(p, m));
    }
    chosen
}

fn expr_size(node: &Expr) -> usize {
    match node {
        Expr::Bool(_) | Expr::Crit(_) | Expr::Cat(..) | Expr::Fa(..) => 1,
        Expr::Not(inner) => expr_size(inner),
        Expr::And(kids) | Expr::Or(kids) => kids.iter().map(expr_size).sum(),
    }
}

/// Exact two-level minimisation for small rules (`1..=MAX_MIN_VARS` distinct atoms);
/// returns an equivalent (often shorter) AST, keeping DNF only if `size(dnf) <= size(node)`.
pub fn minimize(node: &Expr) -> Expr {
    if matches!(node, Expr::Bool(_)) {
        return node.clone();
    }
    let mut ats = Vec::new();
    atoms_of(node, &mut ats);
    let n = ats.len();
    if n == 0 || n > MAX_MIN_VARS {
        return node.clone();
    }
    let total = 1usize << n;
    let mut ones: Vec<u16> = Vec::new();
    for m in 0..total {
        if eval_ast_bits(node, &ats, m as u16) {
            ones.push(m as u16);
        }
    }
    if ones.is_empty() {
        return Expr::Bool(false);
    }
    if ones.len() == total {
        return Expr::Bool(true);
    }
    let mut prods: Vec<Expr> = Vec::new();
    for (v, mk) in qm(n, &ones) {
        let mut lits: Vec<Expr> = Vec::new();
        for (i, a) in ats.iter().enumerate() {
            if ((mk >> i) & 1) != 0 {
                continue;
            }
            if ((v >> i) & 1) != 0 {
                lits.push(a.clone());
            } else {
                lits.push(Expr::Not(Box::new(a.clone())));
            }
        }
        if lits.len() == 1 {
            prods.push(lits.into_iter().next().unwrap());
        } else {
            prods.push(Expr::And(lits));
        }
    }
    let dnf = if prods.len() == 1 {
        prods.into_iter().next().unwrap()
    } else {
        Expr::Or(prods)
    };
    if expr_size(&dnf) <= expr_size(node) {
        dnf
    } else {
        node.clone()
    }
}

/// Render an [`Expr`] AST to compact readable text.
pub fn render(node: &Expr, crits: &CritMap, top: bool) -> String {
    match node {
        Expr::Bool(true) => "always".to_string(),
        Expr::Bool(false) => "never".to_string(),
        Expr::Crit(n) => match crits.get(n) {
            Some(c) => c.short.clone(),
            None => format!("#{n}"),
        },
        Expr::Cat(cat, op, n) => cat_text(*cat, op, *n),
        Expr::Fa(attr, a, b, val) => fa_text(attr, *a, *b, val),
        Expr::Not(inner) => format!("!{}", render(inner, crits, false)),
        Expr::And(kids) | Expr::Or(kids) => {
            let sep = if matches!(node, Expr::Or(_)) {
                " | "
            } else {
                " & "
            };
            let s = kids
                .iter()
                .map(|c| render(c, crits, false))
                .collect::<Vec<_>>()
                .join(sep);
            if top {
                s
            } else {
                format!("({s})")
            }
        }
    }
}

#[inline]
fn cmp_op(v: i64, op: &str, n: i64) -> bool {
    match op {
        "=" => v == n,
        ">=" => v >= n,
        "<=" => v <= n,
        "<" => v < n,
        ">" => v > n,
        _ => false,
    }
}

/// Build a `known` closure for a vehicle class: atoms in `FIXED_CATS` resolve against `fp`.
pub fn context_from_fp<'a>(fp: &'a FpMap, crits: &'a CritMap) -> impl Fn(&Expr) -> Option<bool> + 'a {
    move |atom: &Expr| match atom {
        Expr::Crit(n) => {
            let c = crits.get(n)?;
            if !FIXED_CATS.contains(&c.cat) {
                return None;
            }
            Some(fp.get(&c.cat).map_or(false, |s| s.contains(n)))
        }
        Expr::Cat(cat, op, n) => {
            if !FIXED_CATS.contains(cat) {
                return None;
            }
            let vals = fp.get(cat)?;
            Some(vals.iter().any(|&v| cmp_op(v, op, *n)))
        }
        _ => None,
    }
}

/// Criterion numbers still present in a (simplified) AST.
pub fn atoms(node: &Expr) -> Vec<i64> {
    match node {
        Expr::Bool(_) | Expr::Cat(..) | Expr::Fa(..) => Vec::new(),
        Expr::Crit(n) => vec![*n],
        Expr::Not(inner) => atoms(inner),
        Expr::And(kids) | Expr::Or(kids) => kids.iter().flat_map(atoms).collect(),
    }
}

/// `(readable text, remaining crit list)` for a rule under an optional vehicle FP context.
/// When `fp` is `None`, `simplify` (with `|_| None`) and `minimize` still run.
pub fn simplified(raw: Option<&str>, crits: &CritMap, fp: Option<&FpMap>) -> (Option<String>, Vec<i64>) {
    let Some(raw_s) = raw else {
        return (None, Vec::new());
    };
    if raw_s == FIXED {
        return (Some("fixed".to_string()), Vec::new());
    }
    let r = raw_s.trim();
    if r.is_empty() {
        return (Some(String::new()), Vec::new());
    }
    match parse(r) {
        Ok(ast) => {
            let s = match fp {
                Some(fp_map) => simplify(&ast, &context_from_fp(fp_map, crits)),
                None => simplify(&ast, &|_| None),
            };
            let t = minimize(&s);
            (Some(render(&t, crits, true)), atoms(&t))
        }
        Err(_) => (readable(raw, crits), crit_refs(raw)),
    }
}

/// Simplify a rule under a vehicle FP context (without Quine-McCluskey minimisation) and render.
pub fn readable_in_context(raw: Option<&str>, crits: &CritMap, fp: &FpMap) -> Option<String> {
    let raw_s = raw?;
    if raw_s == FIXED {
        return Some("fixed".to_string());
    }
    let r = raw_s.trim();
    if r.is_empty() {
        return Some(String::new());
    }
    match parse(r) {
        Ok(ast) => Some(render(&simplify(&ast, &context_from_fp(fp, crits)), crits, true)),
        Err(_) => readable(raw, crits),
    }
}

fn eval_expr(node: &Expr, low: &HashSet<i64>, fp: &FpMap, fa: Option<&FaAttrs>) -> Option<bool> {
    match node {
        Expr::Bool(b) => Some(*b),
        Expr::Crit(n) => Some(low.contains(n)),
        Expr::Cat(cat, op, n) => {
            let matched = fp
                .get(cat)
                .map_or(false, |vals| vals.iter().any(|&v| cmp_op(v, op, *n)));
            Some(matched)
        }
        Expr::Fa(attr, a, b, val) => {
            let fa_map = fa?;
            let s = fa_map.get(attr).map(String::as_str).unwrap_or("");
            let sub: String = if *a == 0 {
                String::new()
            } else {
                s.chars().skip(*a - 1).take(*b).collect()
            };
            Some(sub == *val)
        }
        Expr::Not(inner) => Some(!eval_expr(inner, low, fp, fa)?),
        Expr::And(kids) => {
            for c in kids {
                if !eval_expr(c, low, fp, fa)? {
                    return Some(false);
                }
            }
            Some(true)
        }
        Expr::Or(kids) => {
            for c in kids {
                if eval_expr(c, low, fp, fa)? {
                    return Some(true);
                }
            }
            Some(false)
        }
    }
}

/// Evaluate a rule for a concrete vehicle (`fp`: `{cat: set(crits)}`, optional `fa`:
/// `{"fabricCode": .., "colourCode": ..}`). Returns `None` if the rule is unknown/unparsable
/// or depends on FA attributes when `fa` is absent/empty.
pub fn eval_rule(raw: Option<&str>, fp: &FpMap, fa: Option<&FaAttrs>) -> Option<bool> {
    let raw_s = raw?;
    if raw_s == FIXED {
        return None;
    }
    let r = raw_s.trim();
    if r.is_empty() {
        return None;
    }
    if fa_re().is_match(r) && fa.map_or(true, |m| m.is_empty()) {
        return None;
    }
    let ast = parse(r).ok()?;
    let mut low: HashSet<i64> = HashSet::new();
    for (&cat, vals) in fp {
        if cat < 128 {
            low.extend(vals.iter().copied());
        }
    }
    eval_expr(&ast, &low, fp, fa)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_crits() -> CritMap {
        let mut m = CritMap::new();
        // cat 0 (series) is in FIXED_CATS; cat 9 (SA) is not
        m.insert(
            4,
            RuleCrit {
                cat: 0,
                short: "G20".to_string(),
            },
        );
        m.insert(
            142,
            RuleCrit {
                cat: 11,
                short: "US".to_string(),
            },
        );
        m.insert(
            516,
            RuleCrit {
                cat: 9,
                short: "5AS".to_string(),
            },
        );
        m.insert(
            556,
            RuleCrit {
                cat: 9,
                short: "5AU".to_string(),
            },
        );
        m.insert(
            577,
            RuleCrit {
                cat: 9,
                short: "6U3".to_string(),
            },
        );
        m
    }

    #[test]
    fn test_basic_readable_and_crit_refs() {
        let crits = sample_crits();
        assert_eq!(readable(None, &crits), None);
        assert_eq!(readable(Some(FIXED), &crits), Some("fixed".to_string()));
        assert_eq!(readable(Some(""), &crits), Some(String::new()));
        assert_eq!(readable(Some("   "), &crits), Some(String::new()));
        assert_eq!(readable(Some("true()"), &crits), Some("always".to_string()));
        assert_eq!(readable(Some("false()"), &crits), Some("never".to_string()));

        assert!(crit_refs(None).is_empty());
        assert!(crit_refs(Some(FIXED)).is_empty());
        assert!(crit_refs(Some("")).is_empty());

        let r = r#"((boolean(//cat[@val<"128"][crit[@val=516]]) and not(boolean(//cat[@val<"128"][crit[@val=9999]]))))"#;
        assert_eq!(crit_refs(Some(r)), vec![516, 9999]);
        assert_eq!(readable(Some(r), &crits), Some("5AS & !#9999".to_string()));
    }

    #[test]
    fn test_cat_and_fa_formatting() {
        let crits = sample_crits();
        assert_eq!(
            readable(Some(r#"boolean(//cat[@val="255"][crit[@val>=2103]])"#), &crits),
            Some("built>=21-03".to_string())
        );
        assert_eq!(
            readable(Some(r#"boolean(//cat[@val="255"][crit[@val=703]])"#), &crits),
            Some("built=07-03".to_string())
        );
        assert_eq!(
            readable(Some(r#"boolean(//cat[@val="255"][crit[@val<99]])"#), &crits),
            Some("built<99".to_string())
        );
        assert_eq!(
            readable(Some(r#"boolean(//cat[@val="128"][crit[@val=6]])"#), &crits),
            Some("cyl=6".to_string())
        );
        assert_eq!(
            readable(Some(r#"boolean(//cat[@val="129"][crit[@val>=30]])"#), &crits),
            Some("disp>=3L".to_string())
        );
        assert_eq!(
            readable(Some(r#"boolean(//cat[@val="129"][crit[@val=15]])"#), &crits),
            Some("disp=1.5L".to_string())
        );
        assert_eq!(
            readable(Some(r#"boolean(//cat[@val="200"][crit[@val<=5]])"#), &crits),
            Some("cat200<=5".to_string())
        );

        assert_eq!(
            readable(
                Some(r#"boolean(//standardFA[substring(@colourCode,1,4)="475"])"#),
                &crits
            ),
            Some("paint=475".to_string())
        );
        assert_eq!(
            readable(
                Some(r#"boolean(//standardFA[substring(@fabricCode,1,2)="KH"])"#),
                &crits
            ),
            Some("upholstery^=KH".to_string())
        );
        assert_eq!(
            readable(
                Some(r#"boolean(//standardFA[substring(@fabricCode,2,2)="HG"])"#),
                &crits
            ),
            Some("upholstery[2:2]=HG".to_string())
        );
    }

    #[test]
    fn test_balanced() {
        assert!(balanced(""));
        assert!(balanced("a & (b | c)"));
        assert!(!balanced("a) & (b"));
        assert!(!balanced("((a)"));
    }

    #[test]
    fn test_simplify_absorption_and_qm() {
        let crits = sample_crits();
        // Absorption: X | (X & Y) -> X
        let x = Expr::Crit(516);
        let y = Expr::Crit(556);
        let expr = Expr::Or(vec![x.clone(), Expr::And(vec![x.clone(), y.clone()])]);
        let s = simplify(&expr, &|_| None);
        assert_eq!(s, x);

        // Dual absorption: X & (X | Y) -> X
        let expr2 = Expr::And(vec![x.clone(), Expr::Or(vec![x.clone(), y.clone()])]);
        let s2 = simplify(&expr2, &|_| None);
        assert_eq!(s2, x);

        // Double negation & constant folding
        let dn = Expr::Not(Box::new(Expr::Not(Box::new(x.clone()))));
        assert_eq!(simplify(&dn, &|_| None), x);
        assert_eq!(
            simplify(&Expr::Not(Box::new(Expr::Bool(true))), &|_| None),
            Expr::Bool(false)
        );

        // QM: (A & B) | (A & !B) -> A
        let qm_in = Expr::Or(vec![
            Expr::And(vec![x.clone(), y.clone()]),
            Expr::And(vec![x.clone(), Expr::Not(Box::new(y.clone()))]),
        ]);
        let qm_out = minimize(&qm_in);
        assert_eq!(qm_out, x);
        assert_eq!(render(&qm_out, &crits, true), "5AS");

        // Tautology & contradiction
        let taut = Expr::Or(vec![x.clone(), Expr::Not(Box::new(x.clone()))]);
        assert_eq!(minimize(&taut), Expr::Bool(true));
        let contr = Expr::And(vec![x.clone(), Expr::Not(Box::new(x.clone()))]);
        assert_eq!(minimize(&contr), Expr::Bool(false));
    }

    #[test]
    fn test_simplified_and_context() {
        let crits = sample_crits();
        let mut fp = FpMap::new();
        fp.insert(0, [4].into_iter().collect());
        fp.insert(11, [142].into_iter().collect());
        fp.insert(255, [2307].into_iter().collect());
        fp.insert(9, [516].into_iter().collect());

        // Fixed cats (0, 11, 255) resolve; SA cat (9) stays symbolic; FA stays symbolic.
        let raw = concat!(
            r#"boolean(//cat[@val<"128"][crit[@val=4]]) and "#,
            r#"boolean(//cat[@val="255"][crit[@val>=2103]]) and "#,
            r#"(boolean(//cat[@val<"128"][crit[@val=516]]) or "#,
            r#"(boolean(//cat[@val<"128"][crit[@val=516]]) and boolean(//cat[@val<"128"][crit[@val=556]])))"#,
        );
        let (rd, remaining) = simplified(Some(raw), &crits, Some(&fp));
        assert_eq!(rd, Some("5AS".to_string()));
        assert_eq!(remaining, vec![516]);

        // readable_in_context without QM
        assert_eq!(
            readable_in_context(Some(raw), &crits, &fp),
            Some("5AS".to_string())
        );

        // fp=None still runs simplify + minimize
        let raw_taut = concat!(
            r#"(boolean(//cat[@val<"128"][crit[@val=516]]) and boolean(//cat[@val<"128"][crit[@val=556]])) or "#,
            r#"(boolean(//cat[@val<"128"][crit[@val=516]]) and not(boolean(//cat[@val<"128"][crit[@val=556]])))"#,
        );
        let (rd2, rem2) = simplified(Some(raw_taut), &crits, None);
        assert_eq!(rd2, Some("5AS".to_string()));
        assert_eq!(rem2, vec![516]);
    }

    #[test]
    fn test_eval_rule() {
        let mut fp = FpMap::new();
        fp.insert(0, [4].into_iter().collect());
        fp.insert(9, [516].into_iter().collect());
        fp.insert(255, [2307].into_iter().collect());
        fp.insert(128, [4].into_iter().collect());

        assert_eq!(eval_rule(None, &fp, None), None);
        assert_eq!(eval_rule(Some(FIXED), &fp, None), None);
        assert_eq!(eval_rule(Some(""), &fp, None), None);
        assert_eq!(eval_rule(Some("true()"), &fp, None), Some(true));
        assert_eq!(eval_rule(Some("false()"), &fp, None), Some(false));

        let r1 = r#"boolean(//cat[@val<"128"][crit[@val=516]]) and boolean(//cat[@val="255"][crit[@val>=2103]])"#;
        assert_eq!(eval_rule(Some(r1), &fp, None), Some(true));

        let r2 = r#"boolean(//cat[@val<"128"][crit[@val=516]]) and not(boolean(//cat[@val="128"][crit[@val=4]])))"#;
        // Unbalanced paren -> None
        assert_eq!(eval_rule(Some(r2), &fp, None), None);

        let r3 = r#"boolean(//cat[@val<"128"][crit[@val=516]]) and not(boolean(//cat[@val="128"][crit[@val=6]]))"#;
        assert_eq!(eval_rule(Some(r3), &fp, None), Some(true));

        // Category >= 128 should NOT match CRIT_RE (< 128)
        let r_high_cat = r#"boolean(//cat[@val<"128"][crit[@val=2307]])"#;
        assert_eq!(eval_rule(Some(r_high_cat), &fp, None), Some(false));

        // FA rule without FA returns None; with FA evaluates substring
        let r_fa = r#"boolean(//standardFA[substring(@fabricCode,1,2)="KH"]) and boolean(//standardFA[substring(@colourCode,1,4)="475"])"#;
        assert_eq!(eval_rule(Some(r_fa), &fp, None), None);
        let empty_fa = FaAttrs::new();
        assert_eq!(eval_rule(Some(r_fa), &fp, Some(&empty_fa)), None);

        let mut fa = FaAttrs::new();
        fa.insert("fabricCode".to_string(), "KHG7".to_string());
        fa.insert("colourCode".to_string(), "475".to_string());
        assert_eq!(eval_rule(Some(r_fa), &fp, Some(&fa)), Some(true));

        fa.insert("colourCode".to_string(), "300".to_string());
        assert_eq!(eval_rule(Some(r_fa), &fp, Some(&fa)), Some(false));

        // Unknown XPath construct returns None
        let r_unknown = "boolean(odx:executeJob('CBZ_ACT_COND_JOB','ACT_COND','bool')>0)";
        assert_eq!(eval_rule(Some(r_unknown), &fp, None), None);
        let r_unknown2 = r#"boolean(//other[@x="1"])"#;
        assert_eq!(eval_rule(Some(r_unknown2), &fp, None), None);
    }

    #[test]
    fn test_qm_size_guard_and_max_min_vars() {
        let crits = sample_crits();
        // (A | B) & (C | D) has size 4; expanded DNF (A&C)|(A&D)|(B&C)|(B&D) has size 8 > 4,
        // so minimize() must keep the original factored AST.
        let a = Expr::Crit(516);
        let b = Expr::Crit(556);
        let c = Expr::Crit(577);
        let d = Expr::Crit(142);
        let factored = Expr::And(vec![
            Expr::Or(vec![a.clone(), b.clone()]),
            Expr::Or(vec![c.clone(), d.clone()]),
        ]);
        assert_eq!(minimize(&factored), factored);
        assert_eq!(
            render(&factored, &crits, true),
            "(5AS | 5AU) & (6U3 | US)"
        );

        // > MAX_MIN_VARS (9 distinct atoms): minimize returns node unchanged even for a tautology
        let nine: Vec<Expr> = (1..=9).map(Expr::Crit).collect();
        let big = Expr::Or(vec![
            Expr::And(nine.clone()),
            Expr::Not(Box::new(Expr::Crit(1))),
        ]);
        assert_eq!(minimize(&big), big);

        // Unknown FA attribute in parse() returns Err and simplified() falls back to readable()
        let bad_fa = r#"boolean(//standardFA[substring(@unknownAttr,1,2)="XX"])"#;
        assert!(parse(bad_fa).is_err());
        assert_eq!(eval_rule(Some(bad_fa), &FpMap::new(), None), None);
    }

    fn load_fp_xml(path: &std::path::Path) -> FpMap {
        let xml = std::fs::read_to_string(path).expect("read FP XML");
        let cat_block = Regex::new(r#"(?s)<cat\s+val="([0-9]+)"[^>]*>(.*?)</cat>"#).unwrap();
        let crit_tag = Regex::new(r#"<crit\s+val="([0-9]+)""#).unwrap();
        let mut fp = FpMap::new();
        for caps in cat_block.captures_iter(&xml) {
            let cat: i64 = caps[1].parse().unwrap();
            let body = &caps[2];
            let entry = fp.entry(cat).or_insert_with(HashSet::new);
            for cc in crit_tag.captures_iter(body) {
                entry.insert(cc[1].parse::<i64>().unwrap());
            }
        }
        fp
    }

    #[test]
    fn test_parity_against_g020_db() {
        let db_path = std::path::Path::new(r"H:\Docs\ISTA\OpenCAFDMap\workspace\cafd_defs_G020.sqlite");
        if !db_path.exists() {
            eprintln!("skipping G020 DB parity test: {} not found", db_path.display());
            return;
        }
        let conn = rusqlite::Connection::open_with_flags(
            db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("open G020 sqlite read-only");

        let mut crits = CritMap::new();
        {
            let mut stmt = conn
                .prepare("SELECT val, cat, short FROM crit")
                .expect("prepare crit query");
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })
                .expect("query crit");
            for r in rows {
                let (val, cat, short) = r.expect("read crit row");
                crits.insert(val, RuleCrit { cat, short });
            }
        }

        let mut stmt = conn
            .prepare("SELECT id, raw, readable FROM rule")
            .expect("prepare rule query");
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            })
            .expect("query rule");

        let mut total = 0usize;
        let mut mismatches = 0usize;
        for r in rows {
            let (id, raw, db_rd) = r.expect("read rule row");
            total += 1;
            let got = readable(raw.as_deref(), &crits);
            if got != db_rd {
                if mismatches < 10 {
                    eprintln!(
                        "MISMATCH rule id={id}: raw={raw:?}\n  got={got:?}\n  db ={db_rd:?}"
                    );
                }
                mismatches += 1;
            }
        }
        eprintln!("G020 DB readable parity: checked {total} rules, {mismatches} mismatches");
        assert!(total > 0, "expected rules in G020 DB");
        assert_eq!(mismatches, 0, "found {mismatches} readable mismatches out of {total}");
    }

    #[test]
    fn test_simplified_parity_against_python_g20() {
        let db_path = std::path::Path::new(r"H:\Docs\ISTA\OpenCAFDMap\workspace\cafd_defs_G020.sqlite");
        let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let xml_path = repo_root.join(r"data\contexts\G20_LCI_US_330ixDrive_89FF.xml");
        let py_rules = repo_root.join(r"ocm\rules.py");
        if !db_path.exists() || !xml_path.exists() || !py_rules.exists() {
            eprintln!("skipping Python simplified parity test: required files not found");
            return;
        }

        let fp = load_fp_xml(&xml_path);
        assert_eq!(fp.len(), 22, "expected 22 categories in G20 reference FP");

        let conn = rusqlite::Connection::open_with_flags(
            db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("open G020 sqlite read-only");

        let mut crits = CritMap::new();
        {
            let mut stmt = conn.prepare("SELECT val, cat, short FROM crit").unwrap();
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })
                .unwrap();
            for r in rows {
                let (val, cat, short) = r.unwrap();
                crits.insert(val, RuleCrit { cat, short });
            }
        }

        // Collect 200 multi-variable simplified rules (stopping once 200 found to keep debug test fast)
        let mut stmt = conn
            .prepare("SELECT id, raw FROM rule ORDER BY id")
            .unwrap();
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?))
            })
            .unwrap();

        let mut sample: Vec<(i64, Option<String>, Option<String>, Vec<i64>, Option<bool>)> =
            Vec::new();
        for r in rows {
            let (id, raw) = r.unwrap();
            let (rd, ats) = simplified(raw.as_deref(), &crits, Some(&fp));
            let distinct: HashSet<i64> = ats.iter().copied().collect();
            if distinct.len() >= 2 {
                let ev = eval_rule(raw.as_deref(), &fp, None);
                sample.push((id, raw, rd, ats, ev));
                if sample.len() >= 200 {
                    break;
                }
            }
        }
        assert_eq!(sample.len(), 200, "expected at least 200 multi-variable simplified rules");

        let py_script = r#"
import json, sqlite3, sys, xml.etree.ElementTree as ET
repo_root, db_path, xml_path = sys.argv[1], sys.argv[2], sys.argv[3]
ids = [int(x) for x in sys.argv[4].split(",")]
sys.path.insert(0, repo_root)
from ocm import rules

root = ET.parse(xml_path).getroot()
fp = {}
for cat in root.iter():
    if cat.tag.endswith("cat"):
        c = int(cat.attrib["val"])
        s = fp.setdefault(c, set())
        for crit in cat:
            if crit.tag.endswith("crit"):
                s.add(int(crit.attrib["val"]))

con = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
crits = {val: {"cat": cat, "short": short} for val, cat, short in con.execute("SELECT val, cat, short FROM crit")}
known = rules.context_from_fp(fp, crits)
out = {}
for rid in ids:
    raw = con.execute("SELECT raw FROM rule WHERE id = ?", (rid,)).fetchone()[0]
    rd, ats = rules.simplified(raw, crits, known)
    ev = rules.eval_rule(raw, fp, None)
    out[str(rid)] = {"rd": rd, "ats": ats, "ev": ev}
print(json.dumps(out))
"#;
        let id_csv = sample
            .iter()
            .map(|(id, ..)| id.to_string())
            .collect::<Vec<_>>()
            .join(",");

        let output = match std::process::Command::new("python")
            .arg("-c")
            .arg(py_script)
            .arg(repo_root)
            .arg(db_path)
            .arg(&xml_path)
            .arg(&id_csv)
            .output()
        {
            Ok(o) if o.status.success() => o,
            Ok(o) => panic!(
                "python parity check failed: {}",
                String::from_utf8_lossy(&o.stderr)
            ),
            Err(e) => {
                eprintln!("skipping python comparison (python unavailable: {e})");
                return;
            }
        };

        let py_map: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("parse python json");

        let mut exact_matches = 0usize;
        let mut commuted_or_matches = 0usize;
        let mut real_mismatches = 0usize;
        let mut eval_mismatches = 0usize;
        for (id, _raw, rd, ats, ev) in &sample {
            let entry = &py_map[id.to_string()];
            let py_rd = entry["rd"].as_str().map(|s| s.to_string());
            let py_ats: Vec<i64> = entry["ats"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_i64().unwrap())
                .collect();
            let py_ev = entry["ev"].as_bool();
            if *rd == py_rd && *ats == py_ats {
                exact_matches += 1;
            } else {
                // CPython's set(ones) hash-table bucket probing can reorder minterms >= 32
                // relative to ascending BTreeSet order, swapping top-level DNF OR operands
                // while producing the exact same set of prime implicants and remaining crits.
                let same_or_terms = match (rd.as_deref(), py_rd.as_deref()) {
                    (Some(a), Some(b)) => {
                        let mut ta: Vec<&str> = a.split(" | ").collect();
                        let mut tb: Vec<&str> = b.split(" | ").collect();
                        ta.sort_unstable();
                        tb.sort_unstable();
                        let mut sa = ats.clone();
                        let mut sb = py_ats.clone();
                        sa.sort_unstable();
                        sb.sort_unstable();
                        ta == tb && sa == sb
                    }
                    _ => false,
                };
                if same_or_terms {
                    commuted_or_matches += 1;
                } else {
                    if real_mismatches < 10 {
                        eprintln!(
                            "SIMPLIFIED MISMATCH id={id}:\n  rust=({rd:?}, {ats:?})\n  py  =({py_rd:?}, {py_ats:?})"
                        );
                    }
                    real_mismatches += 1;
                }
            }
            if *ev != py_ev {
                if eval_mismatches < 10 {
                    eprintln!("EVAL MISMATCH id={id}: rust={ev:?} py={py_ev:?}");
                }
                eval_mismatches += 1;
            }
        }
        eprintln!(
            "G20 Python-vs-Rust parity ({} multi-var rules): exact={exact_matches}, commuted-OR={commuted_or_matches}, mismatches={real_mismatches}, eval_mismatches={eval_mismatches}",
            sample.len()
        );
        assert_eq!(real_mismatches, 0);
        assert_eq!(eval_mismatches, 0);
    }
}
