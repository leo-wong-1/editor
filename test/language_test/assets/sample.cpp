#include <memory>
#include <string>
#include <vector>

// TODO: keyword in a comment
namespace sample {

template <typename T>
concept Number = std::is_arithmetic_v<T>;

class Shape {
public:
    explicit Shape(std::string name) : name_(std::move(name)) {}
    virtual ~Shape() = default;
    [[nodiscard]] virtual double area() const noexcept = 0;

protected:
    std::string name_;
};

class Circle final : public Shape {
public:
    Circle(double r) : Shape("circle"), radius_{r} {}
    double area() const noexcept override { return 3.14159 * radius_ * radius_; }

private:
    double radius_ = 1.0;
};

template <Number T>
constexpr auto sum(const std::vector<T>& items) -> T {
    T total{};
    for (auto&& item : items) total += item;
    return total;
}

}  // namespace sample

int main() {
    auto shape = std::make_unique<sample::Circle>(2.0);
    auto text = R"(raw "string")" + std::to_string(shape->area());
    return text.empty() ? 1 : static_cast<int>(sample::sum<int>({1, 2, 3})) & 0xFF;
}
