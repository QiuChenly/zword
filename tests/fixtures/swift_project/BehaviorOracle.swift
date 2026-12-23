// Compile only with the bundled sources on the host. No recovered text or
// target library is linked into this oracle. Objective-C dispatch exercises
// both directions of the NSString bridge, including non-ASCII strings.
import Foundation

private struct Inputs: Decodable {
    let integers: [[Int]]
    let strings: [[String]]
}

private struct Results: Encodable {
    var board: [Int] = []
    var limits: [Int] = []
    var reset: [Int] = []
    var presenter: [[String]] = []
    var formatter: [[String]] = []
}

@main enum BehaviorOracle {
    static func main() throws {
        let bytes = FileHandle.standardInput.readDataToEndOfFile()
        let inputs = try JSONDecoder().decode(Inputs.self, from: bytes)
        let board = Board("", budget: 0, step: 1)
        let limits = Limits()
        let presenter = Presenter()
        let formatter = Formatter()
        var results = Results()
        for pair in inputs.integers {
            precondition(pair.count == 2)
            board.budget = pair[0]
            limits.maximum = pair[0]
            results.board.append(board.value(pair[1]))
            results.limits.append(limits.apply(pair[1]))
            limits.maximum = pair[1]
            limits.reset()
            results.reset.append(limits.maximum)
        }
        for pair in inputs.strings {
            precondition(pair.count == 2)
            let old = pair[0], argument = pair[1] as NSString
            presenter.caption = old
            formatter.prefix = old
            let caption = presenter.value(forKey: "caption") as! String
            let prefix = formatter.value(forKey: "prefix") as! String
            let decorated = presenter.perform(#selector(Presenter.decorate(_:)), with: argument)
                .takeUnretainedValue() as! String
            let formatted = formatter.perform(#selector(Formatter.format(_:)), with: argument)
                .takeUnretainedValue() as! String
            presenter.setValue(argument, forKey: "caption")
            formatter.setValue(argument, forKey: "prefix")
            results.presenter.append([caption, presenter.caption, decorated])
            results.formatter.append([prefix, formatter.prefix, formatted])
        }
        FileHandle.standardOutput.write(try JSONEncoder().encode(results))
    }
}
