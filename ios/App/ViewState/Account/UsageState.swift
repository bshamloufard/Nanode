/// This month's usage.
nonisolated struct UsageState: Sendable, Equatable {
    /// "December 2026".
    var period: String = ""
    var total: UsageFigures?
    /// Threads that still exist, most spent first.
    var threads: [ThreadUsageRow] = []
    var isLoading = false
    /// The last read failed; `total` (if any) is the cached answer.
    var failed = false
}

/// One usage line's figures, formatted.
nonisolated struct UsageFigures: Sendable, Equatable {
    /// "$12.40": model and machine together.
    var cost: String
    var modelCost: String
    var machineCost: String
    /// "1.2M tokens".
    var tokens: String
    /// "3h 12m".
    var machineTime: String
    /// "1.4 GB".
    var stored: String
}

nonisolated struct ThreadUsageRow: Identifiable, Sendable, Equatable {
    var id: String
    var title: String
    var figures: UsageFigures
}
