package main

import (
	"bufio"
	"errors"
	"fmt"
	"os"
	"strconv"
)

type parser struct {
	s string
	i int
}

func (p *parser) skip() {
	for p.i < len(p.s) && p.s[p.i] == ' ' {
		p.i++
	}
}

func (p *parser) fail() error {
	if p.i >= len(p.s) {
		return errors.New("unexpected end")
	}
	return fmt.Errorf("unexpected %c at col %d", p.s[p.i], p.i+1)
}

func (p *parser) atom() (int, error) {
	p.skip()
	if p.i < len(p.s) && p.s[p.i] == '(' {
		p.i++
		v, err := p.expr()
		if err != nil {
			return 0, err
		}
		p.skip()
		if p.i >= len(p.s) || p.s[p.i] != ')' {
			return 0, p.fail()
		}
		p.i++
		return v, nil
	}
	start := p.i
	for p.i < len(p.s) && p.s[p.i] >= '0' && p.s[p.i] <= '9' {
		p.i++
	}
	if p.i == start {
		return 0, p.fail()
	}
	return strconv.Atoi(p.s[start:p.i])
}

func (p *parser) term() (int, error) {
	v, err := p.atom()
	if err != nil {
		return 0, err
	}
	p.skip()
	for p.i < len(p.s) && (p.s[p.i] == '*' || p.s[p.i] == '/') {
		op := p.s[p.i]
		p.i++
		r, err := p.atom()
		if err != nil {
			return 0, err
		}
		if op == '*' {
			v *= r
		} else if r == 0 {
			return 0, errors.New("division by zero")
		} else {
			v /= r
		}
		p.skip()
	}
	return v, nil
}

func (p *parser) expr() (int, error) {
	v, err := p.term()
	if err != nil {
		return 0, err
	}
	for p.i < len(p.s) && (p.s[p.i] == '+' || p.s[p.i] == '-') {
		op := p.s[p.i]
		p.i++
		r, err := p.term()
		if err != nil {
			return 0, err
		}
		if op == '+' {
			v += r
		} else {
			v -= r
		}
	}
	return v, nil
}

func eval(line string) (int, error) {
	p := &parser{s: line}
	v, err := p.expr()
	if err != nil {
		return 0, err
	}
	if p.i < len(p.s) {
		return 0, p.fail()
	}
	return v, nil
}

func main() {
	sc := bufio.NewScanner(os.Stdin)
	for sc.Scan() {
		if v, err := eval(sc.Text()); err != nil {
			fmt.Println("error:", err)
		} else {
			fmt.Println(v)
		}
	}
}
