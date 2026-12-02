import Foundation

// TODO: keyword in a comment
protocol Shape {
    var name: String { get }
    func area() -> Double
}

@available(macOS 13, *)
struct Circle: Shape, Hashable {
    let name = "circle"
    var radius: Double = 1.0

    func area() -> Double { .pi * radius * radius }
}

enum LoadError: Error {
    case missing(path: String)
    case invalid
}

func load<T: Decodable>(_ path: String, as type: T.Type = T.self) async throws -> T? {
    guard let data = FileManager.default.contents(atPath: path) else {
        throw LoadError.missing(path: path)
    }
    /* block /* nested */ comment */
    let text = """
        multi-line \(data.count) bytes
        """
    print(text, 0x1F, 1_000.5e2, #"raw "string""#)
    return try? JSONDecoder().decode(type, from: data)
}

let shapes: [any Shape] = [Circle(), Circle(radius: 2)]
let total = shapes.map { $0.area() }.reduce(0, +)
