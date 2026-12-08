import Testing

/// The model chip's words and the effort a request names: one place for
/// the new-thread page and a thread's composer.
@Suite("A model and its effort")
struct ModelChoiceTests {
    let opus = ModelChoice(id: "claude-opus-5-5", name: "Opus 5.5", efforts: ["low", "medium", "high", "xhigh"],
                           defaultEffort: "medium")
    let plain = ModelChoice(id: "other", name: "Other")

    @Test func theSummaryNamesTheEffortItRunsAt() {
        #expect(opus.summary(effort: nil) == "Opus 5.5 · Medium")
        #expect(opus.summary(effort: "xhigh") == "Opus 5.5 · Extra high")
        // One it does not take runs at its default.
        #expect(opus.summary(effort: "max") == "Opus 5.5 · Medium")
        #expect(plain.summary(effort: "high") == "Other")
    }

    @Test func aRequestNamesOnlyAnEffortTheModelTakes() {
        #expect(opus.requestEffort("high") == "high")
        #expect(opus.requestEffort("max") == nil)
        #expect(opus.requestEffort(nil) == nil)
        #expect(plain.requestEffort("high") == nil)
    }
}
