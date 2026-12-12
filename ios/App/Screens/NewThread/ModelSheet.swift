import SwiftUI

/// The composer's model chip, "Opus 5.5 · High": the new-thread page's and
/// a thread's. It opens the model sheet.
struct ModelChip: View {
    let model: ModelChoice
    /// What was picked; nil runs the model's default.
    let effort: String?
    let action: () -> Void

    var body: some View {
        let summary = model.summary(effort: effort)
        Button(action: action) {
            ChipLabel(text: summary, chevron: .down)
        }
        .buttonStyle(.press())
        .inBar()
        .accessibilityLabel("Model: \(summary)")
    }
}

/// The model a thread runs with, and how hard it works: the featured
/// models in one card, the effort under them, and every other model the
/// server offers under "More models" (other providers' land there too).
///
/// Picking changes the binding at once; the sheet stays up so the effort
/// can be set next, and closes with its button or a drag.
struct ModelSheet: View {
    let models: [ModelChoice]
    @Binding var modelID: String?
    /// What was picked; nil runs the model's default.
    @Binding var effort: String?

    @State private var height: CGFloat = 480
    @Environment(\.dismiss) private var dismiss

    private enum Page: Hashable {
        case effort
        case more
    }

    private var selected: ModelChoice? { models.first { $0.id == modelID } }
    /// The models the user can run: a provider they have not connected
    /// offers none here (Settings, Models connects it).
    private var offered: [ModelChoice] { models.filter(\.available) }
    /// A server that features none (one older than the catalog, or one
    /// allowing only models it does not know) has them all in the first list.
    private var anyFeatured: Bool { offered.contains(where: \.featured) }
    private var featured: [ModelChoice] { anyFeatured ? offered.filter(\.featured) : offered }
    private var others: [ModelChoice] { anyFeatured ? offered.filter { !$0.featured } : [] }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: Spacing.xl) {
                    if !featured.isEmpty {
                        SettingsSection {
                            ForEach(featured) { model in
                                ModelRow(model: model, selected: model.id == modelID) { modelID = model.id }
                            }
                        }
                    }
                    if let selected, let current = selected.effort(effort) {
                        SettingsSection {
                            SettingsLinkRow(label: "Effort", detail: EffortLabel.name(current), value: Page.effort)
                        }
                    }
                    SettingsSection {
                        SettingsLinkRow(
                            label: "More models",
                            detail: selected.flatMap { s in others.contains(s) ? s.name : nil },
                            value: Page.more)
                    }
                }
                .pageContent()
                .onGeometryChange(for: CGFloat.self, of: \.size.height) { height = $0 }
            }
            .scrollBounceBehavior(.basedOnSize)
            .background(Palette.background)
            .navigationTitle("Model")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button(role: .close) { dismiss() }
                }
            }
            .navigationDestination(for: Page.self) { page in
                switch page {
                case .effort:
                    if let selected { EffortPage(model: selected, effort: $effort) }
                case .more:
                    MoreModelsPage(models: others, modelID: $modelID)
                }
            }
        }
        // As tall as the first page, so it reads as a menu over the
        // composer rather than a place of its own.
        .appTextSizes()
        .presentationDetents([.height(height + Self.chrome), .large])
        .presentationDragIndicator(.visible)
        .presentationBackground(Palette.background)
    }

    /// The navigation bar and the sheet's top edge above the first card.
    private static let chrome: CGFloat = 64
}

/// A model: its name, what it is for, and a check when it is the one.
private struct ModelRow: View {
    let model: ModelChoice
    let selected: Bool
    let choose: () -> Void

    var body: some View {
        Button(action: choose) {
            HStack(spacing: Spacing.m) {
                VStack(alignment: .leading, spacing: Spacing.xxs) {
                    Text(model.name)
                        .type(.rowTitle)
                        .foregroundStyle(Palette.text)
                    if let description = model.description {
                        Text(description)
                            .type(.caption)
                            .foregroundStyle(Palette.textTertiary)
                    }
                }
                Spacer(minLength: Spacing.m)
                if selected {
                    Glyph("checkmark", size: .small)
                        .transition(.scale.combined(with: .opacity))
                }
            }
            .padding(.vertical, Spacing.m)
            .listRow()
            .contentShape(.rect)
        }
        .buttonStyle(.press(.row))
        .animation(Motion.tone, value: selected)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(selected ? [.isButton, .isSelected] : .isButton)
    }
}

/// How hard the model works: its efforts, least first, with its default
/// marked. Picking one goes back.
private struct EffortPage: View {
    let model: ModelChoice
    @Binding var effort: String?
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        ScrollView {
            SettingsSection(footer: "More effort thinks longer and costs more.") {
                ForEach(model.efforts, id: \.self) { level in
                    row(level)
                }
            }
            .pageContent()
        }
        .scrollBounceBehavior(.basedOnSize)
        .background(Palette.background)
        .navigationTitle("Effort")
        .navigationBarTitleDisplayMode(.inline)
    }

    private func row(_ level: String) -> some View {
        let selected = model.effort(effort) == level
        return Button {
            // The default is sent as no effort at all: the server's own.
            effort = level == model.defaultEffort ? nil : level
            dismiss()
        } label: {
            HStack(spacing: Spacing.m) {
                VStack(alignment: .leading, spacing: Spacing.xxs) {
                    HStack(spacing: Spacing.s) {
                        Text(EffortLabel.name(level))
                            .type(.rowTitle)
                            .foregroundStyle(Palette.text)
                        if level == model.defaultEffort {
                            Text("Default")
                                .type(.caption)
                                .foregroundStyle(Palette.textTertiary)
                        }
                    }
                    if let detail = EffortLabel.detail(level) {
                        Text(detail)
                            .type(.caption)
                            .foregroundStyle(Palette.textTertiary)
                    }
                }
                Spacer(minLength: Spacing.m)
                if selected { Glyph("checkmark", size: .small) }
            }
            .padding(.vertical, Spacing.m)
            .listRow()
            .contentShape(.rect)
        }
        .buttonStyle(.press(.row))
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(selected ? [.isButton, .isSelected] : .isButton)
    }
}

/// Every model outside the first list: older ones the server still
/// allows, and other providers' once there are any.
private struct MoreModelsPage: View {
    let models: [ModelChoice]
    @Binding var modelID: String?

    var body: some View {
        Group {
            if models.isEmpty {
                EmptyState(
                    mark: .symbol("square.stack.3d.up"),
                    title: "More models are coming",
                    detail: "Models from other providers will show up here.")
            } else {
                ScrollView {
                    SettingsSection {
                        ForEach(models) { model in
                            ModelRow(model: model, selected: model.id == modelID) { modelID = model.id }
                        }
                    }
                    .pageContent()
                }
                .scrollBounceBehavior(.basedOnSize)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Palette.background)
        .navigationTitle("More models")
        .navigationBarTitleDisplayMode(.inline)
    }
}
