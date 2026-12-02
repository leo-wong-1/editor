package com.example.sample;

import java.util.List;
import java.util.function.Function;

/** Doc comment. */
// TODO: keyword in a comment
@FunctionalInterface
interface Area {
    double area();
}

public sealed abstract class Sample<T extends Comparable<T>> permits Sample.Circle {
    private static final long LIMIT = 0x1FL + 1_000;
    protected final String name;

    Sample(String name) {
        this.name = name;
    }

    record Point(double x, double y) {}

    static final class Circle extends Sample<Double> implements Area {
        Circle() { super("circle"); }

        @Override
        public double area() { return Math.PI * 2.0f; }
    }

    public static <R> List<R> map(List<String> items, Function<? super String, R> fn) throws Exception {
        var text = """
            text block
            """;
        for (int i = 0; i < items.size() && text != null; i++) {
            if (items.get(i) instanceof String s && !s.isEmpty()) {
                System.out.printf("%s %c%n", s, 'x');
            }
        }
        /* block */
        return items.stream().map(fn).toList();
    }
}
