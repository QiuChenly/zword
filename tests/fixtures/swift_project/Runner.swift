#if MIXED
import Foundation

@objc(TBPresenter) public final class Presenter: NSObject {
    @objc public var caption: String = ""
    public var current: Catalog.Row?
    @objc public func decorate(_ title: String) -> String { caption + title }
}

extension UUID: Displayable {
    public var title: String { uuidString }
}
#endif

#if !BEHAVIOR_ORACLE
@main enum Runner {
    static func main() {
        let arguments = CommandLine.arguments
        let data = arguments.enumerated().map { i, title in
            Catalog.Row(id: i, title: title, tags: ["item"], metrics: [:], note: nil)
        }
        let board = Timeline("Items", budget: data.count, step: 1.25)
        let styles = Canvas(opacity: 1, scale: 1, extent: 0...data.count,
                            grid: [[1, 2]], accents: [], focus: nil, center: (0, 0))
        let catalog = Catalog(revision: 1, entries: data, index: [:])
        let dashboard = Dashboard(board: board, canvas: styles, source: catalog,
            draft: Draft(points: [], isModified: false), state: .ready(catalog),
            tree: .item(data[0]), selected: Bucket(key: "all", values: data,
            grouped: [:], transform: nil), display: board, sortKey: .title)
        print(dashboard.render(), board.value(arguments.count))
        print(String(reflecting: dashboard), String(reflecting: board))
        #if MIXED
        let presenter = Presenter()
        presenter.current = data.first
        let badge = TBBadge()
        badge.title = presenter.decorate(arguments[0])
        print(badge.formattedTitle(), UUID().title)
        #endif
    }
}
#endif
