import Foundation

#if canImport(FoundationModels)
import FoundationModels

if #available(macOS 26, *) {
    switch SystemLanguageModel.default.availability {
    case .available: break
    case .unavailable(.appleIntelligenceNotEnabled): exit(2)
    case .unavailable(.modelNotReady): exit(3)
    default: exit(1)
    }
    guard CommandLine.arguments.count == 2 else { exit(1) }
    if CommandLine.arguments[1] == "--check" { exit(0) }
    guard let input = String(data: FileHandle.standardInput.readDataToEndOfFile(), encoding: .utf8) else {
        exit(1)
    }
    Task {
        do {
            let session = LanguageModelSession(instructions: CommandLine.arguments[1])
            let reply = try await session.respond(to: input, options: GenerationOptions(maximumResponseTokens: 80))
            print(reply.content)
            exit(0)
        } catch {
            exit(4)
        }
    }
    dispatchMain()
}
#endif
exit(1)
