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
/// models, and from there its effort and every other model the server
/// offers.
///
/// Picking changes the binding at once; the page stays so the effort can be
/// set next.
struct ModelSheet: View {
    let models: [ModelChoice]
    @Binding var modelID: String?
    /// What was picked; nil runs the model's default.
    @Binding var effort: String?

    @State private var page = Page.featured
    @Namespace private var checks

    private enum Page { case featured, effort, more }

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
        PageSwap(page) {
            switch page {
            case .featured: first
            case .effort: if let selected { efforts(of: selected) }
            case .more: ChoicePage(title: "More models", back: goBack) { rows(others) }
            }
        }
    }

    private func goBack() { page = .featured }

    private var first: some View {
        ChoicePage(title: "Model") {
            rows(featured)
            if let selected, let current = selected.effort(effort) {
                ChoiceLink(name: "Effort", detail: EffortLabel.name(current)) { page = .effort }
            }
            if !others.isEmpty {
                ChoiceLink(name: "More models", detail: selected.flatMap { others.contains($0) ? $0.name : nil }) {
                    page = .more
                }
            }
        }
    }

    private func rows(_ models: [ModelChoice]) -> some View {
        ForEach(models) { model in
            ChoiceRow(name: model.name, detail: model.description, value: model.id, chosen: modelID, checks: checks) {
                id in
                withAnimation(ChoiceMotion.check) { modelID = id }
            }
        }
    }

    /// Its efforts, least first, with its default marked. The default is
    /// sent as no effort at all: the server's own.
    private func efforts(of model: ModelChoice) -> some View {
        ChoicePage(title: "Effort", back: goBack) {
            ForEach(model.efforts, id: \.self) { level in
                let isDefault = level == model.defaultEffort
                ChoiceRow(
                    name: EffortLabel.name(level),
                    detail: [isDefault ? "Default" : nil, EffortLabel.detail(level)].compactMap { $0 }
                        .joined(separator: " · "),
                    value: level, chosen: model.effort(effort), checks: checks
                ) { level in
                    withAnimation(ChoiceMotion.check, completionCriteria: .logicallyComplete) {
                        effort = isDefault ? nil : level
                    } completion: {
                        goBack()
                    }
                }
            }
            Text("More effort thinks longer and costs more.")
                .type(.subtitle)
                .foregroundStyle(Palette.textSecondary)
                .padding(.horizontal, Layout.edge)
                .padding(.top, Spacing.s)
        }
    }
}
