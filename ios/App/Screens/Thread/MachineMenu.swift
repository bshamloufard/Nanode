import SwiftUI

/// The header's machine button. A tap opens the machine's side where the
/// agent is; held, it offers the rows there.
struct MachineMenu: View {
    let open: (MachineRow?) -> Void

    var body: some View {
        Menu {
            ForEach(MachineRow.allCases) { row in
                Button(row.name, systemImage: row.symbol) { open(row) }
            }
        } label: {
            Glyph("display").iconControl(.glass)
        } primaryAction: {
            open(nil)
        }
        .accessibilityLabel("Machine")
    }
}
