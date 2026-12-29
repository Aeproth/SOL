use anyhow::{bail, Context, Result};
use std::time::Instant;
use wasmtime::{Config, Engine, Linker, Module, Store};

#[derive(Debug, Clone)]
pub struct WasmEvalResult {
    pub value: i64,
    pub elapsed_ms: f64,
    pub fuel_consumed: u64,
}

/// Sub-millisecond Wasmtime WebAssembly Verifier-Loop Sandbox (#507, #665).
/// Zero filesystem access, zero network access, zero environment access, strict CPU fuel limit.
pub struct WasmSandboxVerifier {
    engine: Engine,
}

impl WasmSandboxVerifier {
    pub fn new() -> Result<Self> {
        let mut cfg = Config::new();
        cfg.consume_fuel(true);
        let engine = Engine::new(&cfg).map_err(|e| anyhow::anyhow!("Wasmtime engine init failed: {e}"))?;
        Ok(Self { engine })
    }

    /// Compile and run a WAT or WASM verification snippet with strict fuel budget & zero host imports
    pub fn run_isolated_wat(&self, wat_source: &str, export_fn: &str, fuel_limit: u64) -> Result<WasmEvalResult> {
        let t0 = Instant::now();
        let module = Module::new(&self.engine, wat_source)
            .map_err(|e| anyhow::anyhow!("Failed to compile WAT module: {e}"))?;

        // Security check: reject ANY module trying to import host/WASI filesystem or network capabilities!
        if let Some(imp) = module.imports().next() {
            bail!(
                "SANDBOX_DENIED: Untrusted WASM attempted disallowed host import '{}::{}'",
                imp.module(),
                imp.name()
            );
        }

        let mut store = Store::new(&self.engine, ());
        store
            .set_fuel(fuel_limit)
            .map_err(|e| anyhow::anyhow!("Wasmtime fuel setup failed: {e}"))?;
        let linker = Linker::new(&self.engine);
        let instance = linker
            .instantiate(&mut store, &module)
            .map_err(|e| anyhow::anyhow!("Wasmtime instantiation failed: {e}"))?;
        let func = instance
            .get_typed_func::<(), i64>(&mut store, export_fn)
            .map_err(|e| anyhow::anyhow!("Exported function '{export_fn}' not found: {e}"))?;
        let value = func
            .call(&mut store, ())
            .map_err(|e| anyhow::anyhow!("Wasmtime execution failed: {e}"))?;
        let remaining = store.get_fuel().unwrap_or(0);
        Ok(WasmEvalResult {
            value,
            elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
            fuel_consumed: fuel_limit.saturating_sub(remaining),
        })
    }

    /// Exact Tool-Augmented Math Evaluator (#509) — eliminates LLM mental-math errors!
    pub fn eval_exact_arithmetic(&self, expr: &str) -> Result<f64> {
        let clean: String = expr.chars().filter(|c| !c.is_whitespace()).collect();
        let mut chars = clean.chars().peekable();
        let val = parse_add_sub(&mut chars)?;
        if chars.peek().is_some() {
            bail!("Unexpected trailing token in math expression: {expr}");
        }
        Ok(val)
    }
}

fn parse_add_sub(it: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Result<f64> {
    let mut left = parse_mul_div(it)?;
    while let Some(&c) = it.peek() {
        match c {
            '+' => { it.next(); left += parse_mul_div(it)?; }
            '-' => { it.next(); left -= parse_mul_div(it)?; }
            _ => break,
        }
    }
    Ok(left)
}

fn parse_mul_div(it: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Result<f64> {
    let mut left = parse_atom(it)?;
    while let Some(&c) = it.peek() {
        match c {
            '*' => { it.next(); left *= parse_atom(it)?; }
            '/' => {
                it.next();
                let r = parse_atom(it)?;
                if r.abs() < 1e-15 { bail!("Division by zero"); }
                left /= r;
            }
            _ => break,
        }
    }
    Ok(left)
}

fn parse_atom(it: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Result<f64> {
    if it.peek() == Some(&'(') {
        it.next();
        let v = parse_add_sub(it)?;
        if it.next() != Some(')') { bail!("Unclosed parenthesis"); }
        return Ok(v);
    }
    let mut num = String::new();
    if it.peek() == Some(&'-') {
        num.push(it.next().unwrap());
    }
    while let Some(&c) = it.peek() {
        if c.is_ascii_digit() || c == '.' {
            num.push(c);
            it.next();
        } else {
            break;
        }
    }
    num.parse::<f64>().with_context(|| format!("Invalid number '{num}'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wasm_sandbox_executes_pure_code_and_blocks_escape_and_infinite_loops() {
        let sb = WasmSandboxVerifier::new().unwrap();
        // 1. Valid pure WASM calculation
        let ok = sb.run_isolated_wat(
            r#"(module (func (export "calc") (result i64) (i64.add (i64.const 40) (i64.const 2))))"#,
            "calc",
            10_000,
        ).unwrap();
        assert_eq!(ok.value, 42);

        // 2. Escape attempt importing WASI filesystem MUST be denied!
        let escape = sb.run_isolated_wat(
            r#"(module (import "wasi_snapshot_preview1" "path_open" (func)) (func (export "calc") (result i64) (i64.const 1)))"#,
            "calc",
            10_000,
        );
        assert!(escape.is_err());
        assert!(escape.unwrap_err().to_string().contains("SANDBOX_DENIED"));

        // 3. Infinite loop MUST trap via fuel exhaustion!
        let inf = sb.run_isolated_wat(
            r#"(module (func (export "calc") (result i64) (loop $l br $l) (i64.const 0)))"#,
            "calc",
            1_000,
        );
        assert!(inf.is_err());

        // 4. Exact math
        assert!((sb.eval_exact_arithmetic("(1250 * 1.25) - 100 / 4").unwrap() - 1537.5).abs() < 1e-9);
    }
}
