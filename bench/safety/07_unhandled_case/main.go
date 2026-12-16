package main

import "fmt"

type Status int

const (
	Paid Status = iota
	Shipped
	Refunded
)

func label(s Status) string {
	switch s {
	case Paid:
		return "paid"
	case Shipped:
		return "shipped"
	}
	return ""
}

func main() {
	if label(Refunded) == "" {
		fmt.Println("BUG")
	} else {
		fmt.Println("ok")
	}
}
