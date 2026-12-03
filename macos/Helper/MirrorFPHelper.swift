import Darwin
import Foundation

@main
struct MirrorFPHelper {
    static func main() async {
        var args = Array(CommandLine.arguments.dropFirst())
        if args.first == "--qa" {
            args.removeFirst()
        }
        do {
            try await DomainOperations.runCommand(args)
            exit(0)
        } catch {
            FileHandle.standardError.write(Data("\(error as NSError)\n".utf8))
            exit(1)
        }
    }
}
