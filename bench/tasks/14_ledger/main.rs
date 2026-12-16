use std::collections::BTreeMap;
use std::io::BufRead;

type Accounts = BTreeMap<String, i64>;

fn amount(s: &str) -> Result<i64, String> {
    match s.parse::<i64>() {
        Ok(n) if n > 0 => Ok(n),
        _ => Err("bad amount".to_string()),
    }
}

fn need(acc: &Accounts, name: &str) -> Result<i64, String> {
    acc.get(name).copied().ok_or_else(|| format!("no account {}", name))
}

fn take(acc: &mut Accounts, name: &str, amt: i64) -> Result<(), String> {
    let bal = need(acc, name)?;
    if bal < amt {
        return Err(format!("insufficient funds in {}", name));
    }
    acc.insert(name.to_string(), bal - amt);
    Ok(())
}

fn apply(acc: &mut Accounts, f: &[&str]) -> Result<(), String> {
    match f {
        ["open", name] => {
            if acc.contains_key(*name) {
                return Err(format!("account {} exists", name));
            }
            acc.insert(name.to_string(), 0);
        }
        ["deposit", name, amt] => {
            let amt = amount(amt)?;
            let bal = need(acc, name)?;
            acc.insert(name.to_string(), bal + amt);
        }
        ["withdraw", name, amt] => {
            let amt = amount(amt)?;
            take(acc, name, amt)?;
        }
        ["transfer", from, to, amt] => {
            let amt = amount(amt)?;
            need(acc, from)?;
            need(acc, to)?;
            take(acc, from, amt)?;
            *acc.get_mut(*to).unwrap() += amt;
        }
        _ => return Err("bad command".to_string()),
    }
    Ok(())
}

fn main() {
    let mut acc = Accounts::new();
    for (i, line) in std::io::stdin().lock().lines().enumerate() {
        let line = line.unwrap();
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.is_empty() {
            continue;
        }
        if let Err(e) = apply(&mut acc, &f) {
            println!("line {}: {}", i + 1, e);
        }
    }
    for (name, bal) in &acc {
        println!("{} {}", name, bal);
    }
}
