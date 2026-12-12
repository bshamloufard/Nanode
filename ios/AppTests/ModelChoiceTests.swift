import NanodeProto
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

    /// A thread never changes harness, so its composer offers only the
    /// models its harness runs: Claude Code, Anthropic's; Pi, the rest.
    @Test func aThreadOffersOnlyItsHarnessesModels() {
        let gpt = ModelChoice(id: "gpt-6", name: "GPT-6", provider: .openai)
        func offered(_ harness: Harness?) -> [String]? {
            var t = ThreadLogBuilder.thread()
            t.harness = harness
            return ThreadMapper.model(thread: t, models: [opus, gpt], change: nil)?.models.map(\.id)
        }
        #expect(offered(.claudeCode) == ["claude-opus-5-5"])
        #expect(offered(.pi) == ["gpt-6"])
        // A thread from before harnesses runs Pi.
        #expect(offered(nil) == ["gpt-6"])
        // The new-thread page has no thread yet: every model.
        #expect(ThreadMapper.model(thread: nil, models: [opus, gpt], change: ModelChange(model: "gpt-6"))?.models.count == 2)
    }
}
