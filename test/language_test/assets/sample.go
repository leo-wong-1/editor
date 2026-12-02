// Package sample shows Go highlighting.
package sample

import (
	"context"
	"fmt"
)

// TODO: keyword in a comment
const Limit = 0x1F

type Shape interface {
	Area() float64
}

type Circle struct {
	Radius float64 `json:"radius"`
	label  *string
}

func (c Circle) Area() float64 { return 3.14 * c.Radius * c.Radius }

func Sum[T int | float64](ctx context.Context, items ...T) (total T, err error) {
	ch := make(chan T, len(items))
	go func() {
		defer close(ch)
		for _, item := range items {
			ch <- item
		}
	}()
	for v := range ch {
		select {
		case <-ctx.Done():
			return 0, ctx.Err()
		default:
			total += v
		}
	}
	raw := `raw
string`
	fmt.Printf("%d %q %c\n", total, raw, 'x')
	/* block */
	return total, nil
}
