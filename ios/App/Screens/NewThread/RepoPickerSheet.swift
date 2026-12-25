import SwiftUI

/// Where the agent works: a repository, or none. More than a handful are
/// searched, and grouped by their owner.
struct RepoPickerSheet: View {
    private static let handful = 6

    let repos: [RepoChoice]
    let selectedID: String?
    let choose: (String?) -> Void

    @State private var query = ""
    @State private var isChosen = false
    @Namespace private var checks
    @Environment(\.leave) private var leave

    private var isLong: Bool { repos.count > Self.handful }

    private var shown: [RepoChoice] {
        let q = query.trimmingCharacters(in: .whitespaces).lowercased()
        guard !q.isEmpty else { return repos }
        return repos.filter { $0.fullName.lowercased().contains(q) }
    }

    private var owners: [String] {
        var seen: [String] = []
        for repo in shown where !seen.contains(repo.owner) { seen.append(repo.owner) }
        return seen
    }

    var body: some View {
        ChoicePage(title: "Where should it work?", isSearched: isLong) {
            if isLong { search }
            ForEach(owners, id: \.self) { owner in
                if owners.count > 1 || isLong {
                    SectionLabel(owner)
                        .padding(.horizontal, Layout.edge)
                        .padding(.top, Spacing.m)
                }
                ForEach(shown.filter { $0.owner == owner }) { row($0.name, id: $0.id) }
            }
            if query.isEmpty {
                row("No repository", id: nil)
            } else if shown.isEmpty {
                Text("No repository is called that")
                    .type(.headline)
                    .foregroundStyle(Palette.textSecondary)
                    .padding(.horizontal, Layout.edge)
                    .frame(minHeight: Layout.choiceRow)
            }
        }
        .allowsHitTesting(!isChosen)
    }

    private var search: some View {
        TextField("Search repositories", text: $query)
            .type(.headline)
            .foregroundStyle(Palette.text)
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            .submitLabel(.search)
            .padding(.horizontal, Layout.edge)
            .frame(minHeight: Layout.choiceRow)
    }

    /// The check goes over to it first, and then the page. What is chosen
    /// stays chosen: the page takes no tap on its way out.
    private func row(_ name: String, id: String?) -> some View {
        ChoiceRow(name: name, value: id, chosen: selectedID, checks: checks) { id in
            isChosen = true
            withAnimation(ChoiceMotion.check, completionCriteria: .logicallyComplete) {
                choose(id)
            } completion: {
                leave()
            }
        }
    }
}
