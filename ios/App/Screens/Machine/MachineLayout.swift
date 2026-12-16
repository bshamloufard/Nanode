import SwiftUI

/// How the machine stands on its page. While it has a screen to show, the
/// screen faces the user, straight on and flat: it is what they came to see.
nonisolated enum MachineStance: Hashable, Sendable {
    /// Off: on its back.
    case asleep
    /// The whole screen, as wide as the phone.
    case whole
    /// Higher, and near enough to read.
    case near
    /// The user drives: it is at the top, with the trackpad under it.
    case hands
    /// Rolled level with a phone held sideways, filling it.
    case level(clockwise: Bool)

    /// The camera's stop when the machine comes into this stance.
    var stop: ScreenCamera.Stop {
        switch self {
        case .asleep, .whole, .level: .fit
        case .near: .fill
        case .hands: .close
        }
    }
}

/// Where the machine and the trackpad are on the page, in points from its
/// safe area's top-left corner.
nonisolated struct MachineLayout: Equatable {
    let size: CGSize
    /// How far the keyboard stands above the bottom safe edge now, and at
    /// its tallest: what is above it keeps that room free in advance.
    let keyboard: CGFloat
    let keyboardRoom: CGFloat
    /// How high the words under the machine are.
    let words: CGFloat

    /// Under the header's controls.
    private static let top: CGFloat = Layout.edgeVertical + Layout.tapTarget + Spacing.s
    /// Between the machine, its words and the bar.
    static let gap: CGFloat = Spacing.xl

    /// The machine's thickness.
    private static let depth: CGFloat = 30
    private static let shape = ScreenCamera.desktop.height / ScreenCamera.desktop.width

    /// The bar's top edge, on the bottom of the page or on the keyboard.
    var bar: CGFloat {
        keyboard > 0 ? size.height - keyboard - Spacing.s - Layout.barHeight
            : size.height - Layout.edgeVertical - Layout.barHeight
    }

    /// As wide as a surface that hugs the screen's sides.
    private var width: CGFloat { max(0, size.width - Layout.sheetInset * 2) }

    /// How much of the page the screen takes facing the user: 16:15, or
    /// shorter on a phone that has no room for that over the keyboard. The
    /// same while watching and driving.
    private var nearHeight: CGFloat {
        let room = size.height - keyboardRoom - Spacing.s - Layout.barHeight - Spacing.s - Self.top
        return max(0, min(width * 15 / 16, room))
    }

    /// The trackpad, between the screen and the key row.
    var pad: CGRect {
        let y = Self.top + nearHeight + Spacing.s
        let end = size.height - Layout.edgeVertical - Layout.barHeight - Spacing.s
        return CGRect(x: Layout.sheetInset, y: y, width: width, height: max(0, end - y))
    }

    func face(_ stance: MachineStance) -> CGSize {
        switch stance {
        case .whole:
            return CGSize(width: width, height: width * Self.shape)
        case .asleep:
            let around = (size.width - Layout.edge * 2) / cos(SlabPose.logoYaw * .pi / 180)
            return CGSize(width: around / (1 + Self.shape), height: around * Self.shape / (1 + Self.shape))
        case .near, .hands:
            return CGSize(width: width, height: nearHeight)
        case .level:
            return CGSize(width: width / Self.shape, height: width)
        }
    }

    func pose(_ stance: MachineStance) -> SlabPose {
        let face = face(stance)
        // The middle of what is free over the words.
        let middle = (Self.top + bar - Self.gap - words - Self.gap) / 2
        let x = size.width / 2
        switch stance {
        case .asleep:
            return SlabPose(centre: CGPoint(x: x, y: middle + Spacing.xxl), size: face, depth: Self.depth,
                            yaw: SlabPose.logoYaw, pitch: SlabPose.logoPitch, tip: 90)
        case .whole, .near:
            return SlabPose(centre: CGPoint(x: x, y: middle), size: face, depth: Self.depth)
        case .hands:
            return SlabPose(centre: CGPoint(x: x, y: Self.top + nearHeight / 2), size: face, depth: Self.depth)
        case .level(let clockwise):
            return SlabPose(centre: CGPoint(x: x, y: size.height / 2), size: face, depth: Self.depth, roll: clockwise ? 90 : -90)
        }
    }
}
