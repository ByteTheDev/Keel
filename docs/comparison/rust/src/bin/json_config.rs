// Parses and validates a JSON config into a typed struct.
use serde_json::Value;

struct Config {
    name: String,
    port: i64,
    debug: bool,
    hosts: Vec<String>,
}

fn get_str(j: &Value, key: &str) -> Result<String, String> {
    match j.get(key) {
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err(format!("'{}' must be a string", key)),
    }
}

fn get_int(j: &Value, key: &str) -> Result<i64, String> {
    match j.get(key) {
        Some(Value::Number(n)) => Ok(n.as_f64().unwrap_or(0.0) as i64),
        _ => Err(format!("'{}' must be a number", key)),
    }
}

fn get_list(j: &Value, key: &str) -> Result<Vec<String>, String> {
    let items = match j.get(key) {
        Some(Value::Array(a)) => a,
        _ => return Err(format!("'{}' must be an array", key)),
    };
    let mut out = Vec::new();
    for it in items {
        match it {
            Value::String(s) => out.push(s.clone()),
            _ => return Err(format!("'{}' must contain only strings", key)),
        }
    }
    Ok(out)
}

fn parse_config(src: &str) -> Result<Config, String> {
    let j: Value = serde_json::from_str(src).map_err(|e| e.to_string())?;
    let port = get_int(&j, "port")?;
    if port < 1 || port > 65535 {
        return Err(format!("port out of range: {}", port));
    }
    Ok(Config {
        name: get_str(&j, "name")?,
        port,
        debug: j.get("debug") == Some(&Value::Bool(true)),
        hosts: get_list(&j, "hosts")?,
    })
}

fn main() -> Result<(), String> {
    let src = r#"{"name": "api", "port": 8080, "debug": true, "hosts": ["a.local", "b.local"]}"#;
    let cfg = parse_config(src)?;
    println!("{} on :{} debug={}", cfg.name, cfg.port, cfg.debug);
    for h in &cfg.hosts {
        println!("  host {}", h);
    }
    for bad in [
        r#"{"name": "x", "port": "80"}"#,
        r#"{"name": "x", "port": 99999}"#,
        r#"{"name": 1"#,
    ] {
        match parse_config(bad) {
            Ok(_) => println!("unexpected success"),
            Err(e) => println!("rejected: {}", e),
        }
    }
    Ok(())
}
