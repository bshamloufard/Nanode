import UIKit

/// The pages the demo's browser shows, drawn: what its screenshots and
/// recordings are of.
enum SamplePage {
    /// The shop's cart with the promo code in it.
    case cart(total: String)
    /// The login page after so many wrong passwords. The sixth is locked out.
    case login(tries: Int)

    static let size = CGSize(width: 1280, height: 800)

    func image() -> UIImage {
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        format.opaque = true
        return UIGraphicsImageRenderer(size: Self.size, format: format).image { _ in draw() }
    }

    private func draw() {
        box(0, 0, Self.size.width, Self.size.height, 0, 0.95)
        box(0, 0, Self.size.width, 88, 0, 1)
        text("Northwind", 120, 26, 30, .bold, 0.1)
        switch self {
        case .cart(let total): drawCart(total)
        case .login(let tries): drawLogin(tries)
        }
    }

    private func drawCart(_ total: String) {
        text("Your cart", 120, 150, 46, .bold, 0.1)
        for (i, line) in [
            ("Field notebook, dot grid", "$48.00"), ("Brass pen clip", "$23.00"), ("Pocket ruler", "$13.00"),
        ].enumerated() {
            let y = 246 + CGFloat(i) * 124
            box(120, y, 660, 108, 14, 1)
            box(140, y + 20, 68, 68, 10, 0.88)
            text(line.0, 232, y + 38, 24, .medium, 0.2)
            text(line.1, 682, y + 38, 24, .medium, 0.2)
        }
        box(820, 246, 340, 356, 14, 1)
        text("Subtotal", 848, 276, 22, .regular, 0.45)
        text("$84.00", 1060, 276, 22, .regular, 0.45)
        text("SPRING10", 848, 322, 22, .regular, 0.45)
        text("−$8.40", 1064, 322, 22, .regular, 0.45)
        text(total, 848, 392, 52, .bold, 0.1)
        box(848, 508, 284, 66, 12, 0.12)
        text("Pay now", 944, 526, 24, .semibold, 1)
    }

    private func drawLogin(_ tries: Int) {
        let isLocked = tries > 5
        box(390, 158, 500, 560, 20, 1)
        text("Sign in", 438, 200, 42, .bold, 0.1)
        text("Email", 438, 280, 20, .medium, 0.45)
        box(438, 312, 404, 60, 12, 0.95)
        text("dana@northwind.dev", 460, 328, 22, .regular, 0.2)
        text("Password", 438, 396, 20, .medium, 0.45)
        box(438, 428, 404, 60, 12, 0.95)
        text("••••••••", 460, 444, 22, .regular, 0.2)
        box(438, 528, 404, 66, 12, isLocked ? 0.88 : 0.12)
        text("Sign in", 600, 546, 24, .semibold, isLocked ? 0.6 : 1)
        guard tries > 0 else { return }
        let left = 5 - tries
        text(
            isLocked
                ? "Too many attempts. Try again in a minute."
                : "Wrong password. \(left) \(left == 1 ? "try" : "tries") left.",
            438, 626, 20, .medium, 0.2)
    }

    // MARK: Pieces

    private func box(
        _ x: CGFloat, _ y: CGFloat, _ width: CGFloat, _ height: CGFloat, _ radius: CGFloat, _ grey: CGFloat
    ) {
        UIColor(white: grey, alpha: 1).setFill()
        UIBezierPath(roundedRect: CGRect(x: x, y: y, width: width, height: height), cornerRadius: radius).fill()
    }

    private func text(
        _ words: String, _ x: CGFloat, _ y: CGFloat, _ points: CGFloat, _ weight: UIFont.Weight, _ grey: CGFloat
    ) {
        (words as NSString).draw(
            at: CGPoint(x: x, y: y),
            withAttributes: [
                .font: UIFont.systemFont(ofSize: points, weight: weight),
                .foregroundColor: UIColor(white: grey, alpha: 1),
            ])
    }
}
