import SwiftUI

/// The repository picker once there are more than a handful: a searchable
/// list, grouped by owner.
struct RepoPickerSheet: View {
    /// Up to this many, the picker is a menu.
    static let menuLimit = 6

    let repos: [RepoChoice]
    let selectedID: String?
    let choose: (String?) -> Void
    @State private var query = ""
    @Environment(\.dismiss) private var dismiss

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
        NavigationStack {
            List {
                if query.isEmpty {
                    row(title: "No repository", subtitle: "The agent starts in an empty workspace", id: nil)
                }
                ForEach(owners, id: \.self) { owner in
                    Section(owner) {
                        ForEach(shown.filter { $0.owner == owner }) { repo in
                            row(title: repo.name, subtitle: repo.defaultBranch, id: repo.id)
                        }
                    }
                }
            }
            .listStyle(.insetGrouped)
            .scrollContentBackground(.hidden)
            .background(Palette.background)
            .overlay {
                if shown.isEmpty && !query.isEmpty {
                    ContentUnavailableView.search(text: query)
                }
            }
            .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search repositories")
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            .navigationTitle("Repository")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button(role: .close) { dismiss() }
                }
            }
        }
        .presentationDetents([.large])
    }

    private func row(title: String, subtitle: String, id: String?) -> some View {
        Button {
            choose(id)
        } label: {
            HStack {
                VStack(alignment: .leading, spacing: 3) {
                    Text(title)
                        .type(id == nil ? .rowTitle : .mono, weight: .medium)
                        .foregroundStyle(Palette.text)
                    Text(subtitle)
                        .type(id == nil ? .caption : .monoTiny)
                        .foregroundStyle(Palette.text(0.45))
                }
                Spacer()
                if id == selectedID {
                    Image(systemName: "checkmark")
                        .font(.system(size: 14, weight: .semibold))
                        .foregroundStyle(Palette.text)
                }
            }
            .contentShape(.rect)
        }
        .listRowBackground(Palette.card)
        .accessibilityAddTraits(id == selectedID ? .isSelected : [])
    }
}
