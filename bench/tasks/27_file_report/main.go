package main

import (
	"fmt"
	"os"
	"strings"
)

func describe(path string) (string, bool) {
	data, err := os.ReadFile(path)
	if err != nil {
		return path + ": not found", false
	}
	s := string(data)
	return fmt.Sprintf("%s: %d lines, %d words, %d bytes", path, strings.Count(s, "\n"), len(strings.Fields(s)), len(s)), true
}

func main() {
	var report strings.Builder
	missing := false
	for _, p := range os.Args[1:] {
		d, ok := describe(p)
		missing = missing || !ok
		report.WriteString(d + "\n")
	}
	if err := os.WriteFile("report.tmp", []byte(report.String()), 0o644); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(2)
	}
	data, err := os.ReadFile("report.tmp")
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(2)
	}
	fmt.Print(string(data))
	if err := os.Remove("report.tmp"); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(2)
	}
	if missing {
		os.Exit(1)
	}
}
