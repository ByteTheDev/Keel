use std::io::BufRead;

struct P<'a> {
    s: &'a [u8],
    i: usize,
}

impl<'a> P<'a> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    fn skip(&mut self) {
        while self.peek() == Some(b' ') {
            self.i += 1;
        }
    }

    fn fail(&self) -> String {
        match self.peek() {
            None => "unexpected end".to_string(),
            Some(c) => format!("unexpected {} at col {}", c as char, self.i + 1),
        }
    }

    fn atom(&mut self) -> Result<i64, String> {
        self.skip();
        if self.peek() == Some(b'(') {
            self.i += 1;
            let v = self.expr()?;
            self.skip();
            if self.peek() != Some(b')') {
                return Err(self.fail());
            }
            self.i += 1;
            return Ok(v);
        }
        let start = self.i;
        while self.peek().map_or(false, |c| c.is_ascii_digit()) {
            self.i += 1;
        }
        if self.i == start {
            return Err(self.fail());
        }
        Ok(std::str::from_utf8(&self.s[start..self.i]).unwrap().parse().unwrap())
    }

    fn term(&mut self) -> Result<i64, String> {
        let mut v = self.atom()?;
        self.skip();
        while let Some(op @ (b'*' | b'/')) = self.peek() {
            self.i += 1;
            let r = self.atom()?;
            if op == b'*' {
                v *= r;
            } else if r == 0 {
                return Err("division by zero".to_string());
            } else {
                v /= r;
            }
            self.skip();
        }
        Ok(v)
    }

    fn expr(&mut self) -> Result<i64, String> {
        let mut v = self.term()?;
        while let Some(op @ (b'+' | b'-')) = self.peek() {
            self.i += 1;
            let r = self.term()?;
            v = if op == b'+' { v + r } else { v - r };
        }
        Ok(v)
    }
}

fn eval(line: &str) -> Result<i64, String> {
    let mut p = P { s: line.as_bytes(), i: 0 };
    let v = p.expr()?;
    if p.i < p.s.len() {
        return Err(p.fail());
    }
    Ok(v)
}

fn main() {
    for line in std::io::stdin().lock().lines() {
        match eval(&line.unwrap()) {
            Ok(v) => println!("{}", v),
            Err(e) => println!("error: {}", e),
        }
    }
}
