package main

import (
	"bufio"
	"errors"
	"fmt"
	"os"
	"sort"
	"strconv"
	"strings"
)

func amount(s string) (int, error) {
	n, err := strconv.Atoi(s)
	if err != nil || n <= 0 {
		return 0, errors.New("bad amount")
	}
	return n, nil
}

func need(acc map[string]int, name string) (int, error) {
	bal, ok := acc[name]
	if !ok {
		return 0, fmt.Errorf("no account %s", name)
	}
	return bal, nil
}

func take(acc map[string]int, name string, amt int) error {
	bal, err := need(acc, name)
	if err != nil {
		return err
	}
	if bal < amt {
		return fmt.Errorf("insufficient funds in %s", name)
	}
	acc[name] = bal - amt
	return nil
}

func apply(acc map[string]int, f []string) error {
	switch {
	case f[0] == "open" && len(f) == 2:
		if _, ok := acc[f[1]]; ok {
			return fmt.Errorf("account %s exists", f[1])
		}
		acc[f[1]] = 0
	case f[0] == "deposit" && len(f) == 3:
		amt, err := amount(f[2])
		if err != nil {
			return err
		}
		bal, err := need(acc, f[1])
		if err != nil {
			return err
		}
		acc[f[1]] = bal + amt
	case f[0] == "withdraw" && len(f) == 3:
		amt, err := amount(f[2])
		if err != nil {
			return err
		}
		return take(acc, f[1], amt)
	case f[0] == "transfer" && len(f) == 4:
		amt, err := amount(f[3])
		if err != nil {
			return err
		}
		if _, err := need(acc, f[1]); err != nil {
			return err
		}
		if _, err := need(acc, f[2]); err != nil {
			return err
		}
		if err := take(acc, f[1], amt); err != nil {
			return err
		}
		acc[f[2]] += amt
	default:
		return errors.New("bad command")
	}
	return nil
}

func main() {
	acc := map[string]int{}
	sc := bufio.NewScanner(os.Stdin)
	for n := 1; sc.Scan(); n++ {
		f := strings.Fields(sc.Text())
		if len(f) == 0 {
			continue
		}
		if err := apply(acc, f); err != nil {
			fmt.Printf("line %d: %v\n", n, err)
		}
	}
	names := make([]string, 0, len(acc))
	for k := range acc {
		names = append(names, k)
	}
	sort.Strings(names)
	for _, k := range names {
		fmt.Println(k, acc[k])
	}
}
