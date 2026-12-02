package com.example.sample

import kotlin.math.PI

// TODO: keyword in a comment
sealed interface Shape {
    val name: String
    fun area(): Double
}

data class Circle(val radius: Double = 1.0) : Shape {
    override val name get() = "circle"
    override fun area() = PI * radius * radius
}

object Registry {
    const val LIMIT = 0x1F
    private val shapes = mutableListOf<Shape>()

    @JvmStatic
    fun register(vararg items: Shape) = shapes.addAll(items)
}

suspend fun <T : Shape> describe(shape: T?): String = when (shape) {
    null -> "nothing"
    is Circle if shape.radius > 1 -> "big ${shape.name}: ${"%.2f".format(shape.area())}"
    else -> """raw
        |string""".trimMargin()
}

fun main() {
    val items = listOf(Circle(), Circle(2.5)).filter { it.area() > 1e-3 }
    for ((index, item) in items.withIndex()) println("$index: $item\n")
    /* block */
}
