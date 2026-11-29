//! Output lines, time tables and the comparison of two outputs.
//!
//! Every command that writes results writes JSON lines with a `key` (the
//! frame), a `result` (what must not change between builds) and `ms` (named
//! times), so `diff` works on any two of them.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::Path;

use anyhow::{Context, Result};
use serde_json::{Value, json};

/// Times per part, ms.
#[derive(Default)]
pub struct Times(BTreeMap<String, Vec<f32>>);

impl Times {
    pub fn add(&mut self, part: &str, ms: f32) {
        self.0.entry(part.into()).or_default().push(ms);
    }

    pub fn print(&self) {
        if self.0.is_empty() {
            return;
        }
        println!(
            "{:<22} {:>6} {:>8} {:>8} {:>8}",
            "part", "n", "mean", "p50", "p90"
        );
        for (k, v) in &self.0 {
            let mut s = v.clone();
            s.sort_by(f32::total_cmp);
            let at = |q: f32| s[((s.len() - 1) as f32 * q).round() as usize];
            let mean = s.iter().sum::<f32>() / s.len() as f32;
            println!(
                "{k:<22} {:>6} {mean:>8.2} {:>8.2} {:>8.2}",
                s.len(),
                at(0.5),
                at(0.9)
            );
        }
    }
}

/// An output file, when one was asked for.
pub struct Out(Option<std::fs::File>);

impl Out {
    pub fn new(path: Option<&Path>) -> Result<Self> {
        path.map(|p| std::fs::File::create(p).with_context(|| format!("creating {}", p.display())))
            .transpose()
            .map(Self)
    }

    pub fn line(&mut self, key: &str, result: Value, ms: Value) -> Result<()> {
        if let Some(f) = self.0.as_mut() {
            writeln!(f, "{}", json!({ "key": key, "result": result, "ms": ms }))?;
        }
        Ok(())
    }
}

/// The same value: numbers compared as the f32 they were (JSON text parses
/// back a unit off in the last place).
pub fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            x.as_f64().map(|v| v as f32) == y.as_f64().map(|v| v as f32)
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same(x, y))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

/// The top-level fields in which two results differ.
pub fn differing(a: &Value, b: &Value) -> Vec<String> {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => x
            .keys()
            .chain(y.keys().filter(|k| !x.contains_key(*k)))
            .filter(|k| !same(&a[k.as_str()], &b[k.as_str()]))
            .cloned()
            .collect(),
        _ if same(a, b) => vec![],
        _ => vec!["result".into()],
    }
}

fn load(path: &Path) -> Result<(BTreeMap<String, Value>, Times)> {
    let file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let (mut results, mut times) = (BTreeMap::new(), Times::default());
    for line in std::io::BufReader::new(file).lines() {
        let v: Value = serde_json::from_str(&line?)?;
        let key = v["key"].as_str().context("a line without a key")?;
        results.insert(key.to_string(), v["result"].clone());
        if let Some(ms) = v["ms"].as_object() {
            for (k, t) in ms {
                if let Some(t) = t.as_f64() {
                    times.add(k, t as f32);
                }
            }
        }
    }
    Ok((results, times))
}

pub fn diff(a: &Path, b: &Path) -> Result<()> {
    let (ra, ta) = load(a)?;
    let (rb, tb) = load(b)?;
    let mut differ = 0;
    let mut both = 0;
    for (key, va) in &ra {
        let Some(vb) = rb.get(key) else {
            println!("{key}: only in {}", a.display());
            differ += 1;
            continue;
        };
        both += 1;
        let fields = differing(va, vb);
        if !fields.is_empty() {
            differ += 1;
            for f in &fields {
                println!("{key}: {f}: {} -> {}", va[f.as_str()], vb[f.as_str()]);
            }
        }
    }
    for key in rb.keys().filter(|k| !ra.contains_key(*k)) {
        println!("{key}: only in {}", b.display());
        differ += 1;
    }
    println!("{both} in both, {differ} differ\n");
    println!("{}", a.display());
    ta.print();
    println!("{}", b.display());
    tb.print();
    Ok(())
}
