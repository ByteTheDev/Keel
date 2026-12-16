use std::io::BufRead;

fn eval(line: &str) -> Result<i64, String> {
    let mut stack: Vec<i64> = Vec::new();
    for tok in line.split_whitespace() {
        match tok {
            "+" | "-" | "*" | "/" => {
                let b = stack.pop().ok_or("stack underflow")?;
                let a = stack.pop().ok_or("stack underflow")?;
                stack.push(match tok {
                    "+" => a + b,
                    "-" => a - b,
                    "*" => a * b,
                    _ => {
                        if b == 0 {
                            return Err("division by zero".into());
                        }
                        a / b
                    }
                });
            }
            _ => stack.push(tok.parse().map_err(|_| format!("bad token {}", tok))?),
        }
    }
    if stack.len() != 1 {
        return Err(format!("expected one value, found {}", stack.len()));
    }
    Ok(stack[0])
}

fn main() {
    for line in std::io::stdin().lock().lines() {
        match eval(&line.unwrap()) {
            Ok(v) => println!("{}", v),
            Err(e) => println!("error: {}", e),
        }
    }
}
