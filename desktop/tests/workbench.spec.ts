import { expect, test, type Page } from '@playwright/test'
import type { Request } from '../src/contract'

declare const process: { env: { SCREENSHOTS?: string } }

// Test-only transport. The shipping application never imports these responses.
async function connect(page: Page) {
  await page.addInitScript(() => {
    const delay = (ms: number) => new Promise(resolve => setTimeout(resolve, ms))
    const state = window as any
    const callbacks = new Map<number, (e: object) => void>()
    const listeners: Record<string, number> = {}
    state.isTauri = true
    state.calls = []
    state.waiting = []
    state.pending = {}
    state.drop = (paths: string[]) => callbacks.get(listeners['tauri://drag-drop'])!({ payload: { paths, position: { x: 52, y: 120 } } })
    const address = (n: number) => `0x${(0x100001250 + n * 48).toString(16)}`
    const methods = ['title.getter','title.setter','title.modify','budget.getter','budget.setter','budget.modify','delegate.getter','delegate.setter','delegate.modify','onChange.getter','onChange.setter','onChange.modify','init','value','describe']
    const items = Array.from({ length: 95 }, (_, i) => ({ id: String(i), name: i < methods.length ? `TrailBook.Board.${methods[i]}` : `sub_${address(i).slice(2)}`, address: address(i), kind: 'function' }))
    const types = ['TrailBook.Board', 'TrailBook.Canvas','TrailBook.Catalog','TrailBook.Catalog.Row','TrailBook.Catalog.SortKey','TrailBook.Dashboard','TrailBook.Draft','TrailBook.Draft.Row','TrailBook.Phase','TrailBook.Presenter','TrailBook.Problem','TrailBook.Timeline','TrailBook.Tree']
    const fields = ['title', 'budget', 'step', 'delegate','onChange'].map((name,i) => ({ name, id: 'field:'+i, detail: ['Swift.String · +16','Swift.Int · +32','Swift.Double · +40','weak Board? · +48','@Sendable () -> () · +56'][i], kind:'field' }))
    const related = methods.map((name,i) => ({id:'method:'+i, kind:'method', name, detail:address(i), address:address(i)}))
    state.__TAURI_INTERNALS__ = {
      metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
      transformCallback(cb: (event: object) => void) { const id = callbacks.size + 1; callbacks.set(id, cb); return id },
      async invoke(cmd: string, args: any) {
        const r: Request = args?.request
        if (cmd === 'plugin:event|listen') { listeners[args.event] = args.handler; return args.handler }
        if (cmd === 'type_packs') return ['SDKs/Apple/MacOSX15.sdk', 'SDKs/Apple/MacOSX16.sdk', 'Libraries/Qt/6.8.1/macos']
        if (cmd === 'type_help') {
          state.helpCalls = [...(state.helpCalls || []), args]
          if (args.pack && args.name === 'String') {
            if (!args.pack.startsWith('SDKs/Apple/')) return []
            return [{name:'String', language:'Swift', module:'Swift', origin:args.pack + '/Swift.swiftinterface:12', declaration:'struct String'}]
          }
          if (args.name === 'String' || args.name === 'Swift.String') return [{name:'String',language:'Swift',module:'Swift',declaration:'struct String',doc:'由 Unicode 字符组成的文本。',origin:'Swift 标准库',arch:args.arch,size:16,alignment:8}]
          return []
        }
        if (cmd === 'open_input') {
          if (args.path === 'bad') throw new Error('无法识别文件格式')
          return { id: 'file-1', name: 'TrailBook', size: 169344, path:'/Samples/TrailBook', slices: [{id:'0',name:'x86_64',size:85536},{id:'1',name:'arm64',size:83808}] }
        }
        if (cmd !== 'analyze' || !r) throw new Error('unexpected call ' + cmd)
        state.calls.push(r)
        if (r.operation === 'prepare' || r.operation === 'export') {
          const phase = r.operation === 'prepare'
            ? { stage:2, total:4, detail:'核对架构' }
            : { stage:1, total:3, detail:'等待选择导出目录' }
          const payload = { id:r.id, slice:r.slice ?? '', operation:r.operation, taskId:r.taskId ?? null, ...phase }
          state.progress = [...(state.progress ?? []), payload]
          state.emitProgress = (value: object) => callbacks.get(listeners['analysis-progress'])?.({ payload:value })
          state.emitProgress(payload)
        }
        const index = state.waiting.findIndex(({ match }: { match: Partial<Request> }) =>
          Object.entries(match).every(([key, value]) => r[key as keyof Request] === value))
        if (index !== -1) {
          const [{ name }] = state.waiting.splice(index, 1)
          const reply = await new Promise<{ error?: string; text?: string }>(resolve => { state.pending[name] = resolve })
          delete state.pending[name]
          if (reply.error) throw new Error(reply.error)
          if (reply.text) return { title:r.item?.name, text:reply.text, status:'complete', language:'C', related:[], warnings:[] }
        }
        if (r.operation === 'cancel') return 'cancelled'
        if (r.operation === 'prepare') {
          await delay(35)
          return { arch:r.slice === '0' ? 'x86_64':'arm64',format:'macho',binaryId:'a'.repeat(64),status:'ready',counts:{functions:95,swift:13,segments:6},warnings:[],entry:address(0),traceBackend:state.traceEnabled ? 'Unicorn' : undefined }
        }
        if (r.operation === 'debug' && state.traceEnabled) {
          const action=JSON.parse(r.query!)
          const registers=(n:number)=>({rax:`0x${n.toString(16)}`,rbx:'0x0',rcx:'0x0',rdx:'0x0',rsi:'0x1',rdi:'0x1000',rbp:'0x7000',rsp:'0x6ff0',r8:'0x0',r9:'0x0',r10:'0x0',r11:'0x0',r12:'0x0',r13:'0x0',r14:'0x0',r15:'0x0',rflags:'0x202',rip:'0xf000000000000004'})
          const initial=registers(0)
          const regions=[{start:'0x1000',size:16,perm:'rw-',name:'__DATA',data:'e8030000000000000000000000000000',truncated:false,code:false},{start:'0xf000000000000000',size:64,perm:'r-x',name:'__TEXT',data:'00'.repeat(64),truncated:false,code:true}]
          state.records ??= []
          const library = () => state.records.map((r:any)=>({id:r.recording,label:r.label,pc:r.pc,steps:r.steps.length,compatible:true}))
          const chosen = () => action.recording ? state.records.find((r:any)=>r.recording===action.recording) : state.records[0]
          if (action.action==='list') return {state:'list',recordings:library()}
          if (action.action==='get') return {...(chosen() ?? {state:'exited'}),recordings:library()}
          if (action.action==='snapshot') return {state:'stopped',pid:17,pc:state.stopPC??'0xf000000000000003',registers:initial,regions,truncated:false,thread:1,module:'fixture'}
          if (action.action==='launch') { state.launch=action; return {state:'ready',pid:17,pc:'0xf000000000000003',registers:initial,threads:[{id:1,pc:'0xf000000000000003'}]} }
          if (action.action==='breakpoint') return {state:'set',address:action.address,locations:1}
          if (action.action==='continue') {
            state.stopPC=action.address
            return {state:'stopped',pid:17,pc:state.stopPC,registers:initial,thread:1,module:'fixture'}
          }
          if (action.action==='record') {
            const steps=[{pc:state.stopPC,registers:initial,changes:[]},{pc:'0xf000000000000005',registers:{...registers(0xd48),rip:'0xf000000000000005'},changes:[{op:'write',address:'0x1000',size:8,value:'0xd48'}]}]
            const {recording,label}=state.launch
            const previous=state.records.find((r:any)=>r.recording===recording)
            const id=recording||state.launch.session
            const saved={state:'recorded',pid:17,registers:initial,regions,pc:state.stopPC,entry:action.entry??state.stopPC,steps,stopReason:'returned',label:label||previous?.label||'未命名',recording:id}
            state.records=[saved,...state.records.filter((r:any)=>r.recording!==recording)]
            return {...saved,recordings:library()}
          }
          if (action.action==='replay') {
            const r=state.records.find((x:any)=>x.recording===action.recording)
            return {...r,recordings:library(),replay:{equal:true,matched:r.steps.length,total:r.steps.length,detail:'录制和模拟一致',stop:'returned',steps:r.steps.map((s:any)=>({pc:s.pc,changes:{},memory:s.changes??[]})),path:{statements:[{step:1,code:'store_u64(0x1000, 0xd48)',derived:true}]}}}
          }
          if (action.action==='stop') return {state:'exited'}
          throw new Error('unexpected live action')
        }
        if (r.operation === 'trace') {
          if (r.slice !== '0' || !state.traceEnabled) throw new Error('unsupported slice')
          const path = state.withPath ? {visited:2,available:5,branches:1,stack_writes:0,unknown:1,truncated:false,statements:[
            {step:0,kind:'read',code:'let read1 = load_u64(buffer + 0x0)',value:'0x2a',derived:true},
            {step:0,kind:'branch',code:'observed_branch(step_1)',value:address(1),derived:false},
            {step:1,kind:'return',code:'return read1',value:'0x2a',derived:true},
          ]} : undefined
          return {path,backend:'Unicorn · x86_64',entry:r.item?.address,stop:'returned',detail:'函数已返回',initial:{rax:'0x0',rdi:'0x9000'},final:{rax:'0x2a'},steps:[
            {pc:address(0),next:address(1),instruction:'mov rax,[rdi]',changes:{rax:'0x2a'},memory:[{op:'read',address:'0x9000',size:8,value:'0x2a'}]},
            {pc:address(1),next:'0x700000040000',instruction:'ret',changes:{rsp:'0x8000'},memory:[]},
          ]}
        }
        if (r.operation === 'export') return '/Tests/TrailBook-swift'
        if (r.operation === 'list') {
          if (r.query === 'slow') return { items:[items[0]], total:1 }
          const all = r.section === 'functions' ? items : types.map((name,i) => ({id:String(i),name,kind:r.section,address:address(100 + i)}))
          const result = all.filter(item => item.name.includes(r.query || ''))
          const first = r.offset ?? 0, last = first + (r.limit || 75)
          return { items:result.slice(first,last), total:result.length, next:last < result.length ? last : undefined }
        }
        const item = r.item!
        if (state.compare && (r.view === 'decompile' || r.graph)) {
          const pc = (n: number) => `0x${(0xf000000000000003n + BigInt(n)).toString(16)}`
          const graph = { entry:pc(0), artifact:(item.id === '0' ? 'b' : 'c').repeat(64), instructions:1001, blocks:2, status:'complete' }
          const result = {title:item.name, graph, status:'complete', warnings:[], related:[]}
          if (r.graph) {
            if (r.graph.artifact !== graph.artifact || item.address !== graph.entry) throw new Error('wrong graph')
            const sites = Array.from({length:1001}, (_, n) => [pc(n)])
            const text = sites.map(([addr], i) => `${addr}  ${i === 1000 ? 'C3  ret' : '90  nop'}`).join('\n')
            return { ...result, sites, text, language:'asm' }
          }
          const structured = state.compare === 'method'
          return {...result, language:'c', text:'int example(int rdi) {\n  if (rdi) return 1;\n  return 2;\n}',
            source:structured ? 'return self.value' : 'int example(int selector) {\n  if (selector) return 1;\n  return 2;\n}',
            sourceBasis:structured ? 'integer_ir' : 'readable_view', sites:[[],[pc(999),pc(998)],[pc(1000)],[]],
            parameters:[{name:'selector',register:'rdi',role:'selector',facts:[{address:pc(999),detail:'与 0x0 比较 · 32 位'}]}]}
        }
        if (state.metadata && r.section === 'swift' && r.view === 'declaration') {
          const detail = 'Synchronization.Mutex<(left: Swift.Int, right: Swift.Int)>'
          const accessors = ['类型访问器', '元数据辅助函数'].map((name, i) => ({
            kind:'instruction', id:`metadata:${address(i)}`, name, address:address(i), detail:`查看汇编 · ${address(i)}`,
          }))
          const text = [
            `// Descriptor ${item.address} · Complete`, 'class Storage {',
            `    // Noncopyable runtime path: accessor ${address(0)}, type record ${address(5)}`,
            `    let pair: ${detail}`, `    // helper ${address(1)}, offset slot ${address(7)}`,
            `    let other = ${address(6)}`, '}',
          ].join('\n')
          return { title:item.name, address:item.address, language:'swift', status:'complete', text,
            fields:[{ kind:'field', id:'field:swift:0:0', name:'pair', address:address(7), detail, accessors },
              { kind:'field', id:'field:swift:0:1', name:'other', accessors:[accessors[1]] }], related:[], warnings:[] }
        }
        if (state.metadata && r.view === 'assembly') return {
          title:item.name, address:item.address, language:'asm', status:'complete', text:`${item.address}   push   rbp`, related:[], warnings:[],
        }
        if (state.scalar && r.view === 'decompile') return {
          title:item.name, address:item.address, language:'C', status:'complete', related:[], warnings:[], fields,
          sourceBasis:state.scalar, source:state.scalar === 'swift_integer_cfg'
            ? 'if arg1 < 0 { return 0 }\nreturn max(arg1, self.budget)'
            : state.scalar === 'swift_constant_store_ir' ? 'self.budget = 1048576' : 'return min(self->budget, 1048576);',
          text:'return sub_10000ace0(1048576);'
        }
        if (state.bridge && r.view === 'decompile') return {
          title:item.name, address:item.address, language:'C', status:'partial', related:[], warnings:[],
          text:item.address === '0x10000ace0' ? 'return [super init];' : 'return sub_10000ace0(/* unknown arguments */);'
        }
        if (r.section === 'objc' && r.view === 'declaration') {
          const accessors = [
            { kind:'method', id:'method:objc:0:0', name:'budget', address:address(3), detail:'读取 _budget @ 0x1000012e4 · getter' },
            { kind:'method', id:'method:objc:0:1', name:'setBudget:', address:address(4), detail:'写入 _budget @ 0x100001314 · setter' },
          ]
          const unresolved = {kind:'method', id:'method:objc:0:2', name:'sub_100001310', detail:'未定位入口'}
          const text = `@interface Board { int _budget; }\n- (int)budget; // IMP ${address(3)}\n- (void)setBudget:(int)arg1; // IMP ${address(4)}\n- (void)${unresolved.name};\n@end`
          return { title:item.name, language:'objective-c', status:'complete', text,
            fields:[{ kind:'field', id:'field:objc:0:0', name:'_budget', detail:'int · +0x10', accessors }], related:[...accessors, unresolved] }
        }
        if (r.section === 'qt' && r.view === 'declaration') {
          const related = ['int', 'QString'].map((ty, i) => ({
            kind:'method', id:`method:qt:0:${i}`, name:'select', address:address(2), detail:`select(${ty}) · 共享分发器`,
          }))
          const text = `// QMetaObject ${item.address}\nvoid select(int); // ${address(2)}\nvoid select(QString); // ${address(2)}`
          return { title:item.name, address:item.address, language:'cpp', status:'complete', text, related, warnings:[] }
        }
        const decl = [
          '// Swift pseudocode for TrailBook.Board',
          '// Descriptor 0x100008b98 · Complete',
          '// Instance size 72 bytes',
          '', 'class Board: TrailBook.Displayable {',
          '    var title: Swift.String', '    var budget: Swift.Int', '    let step: Swift.Double',
          '    weak var delegate: Swift.Optional<TrailBook.Board>',
          '    var onChange: Swift.Optional<@MainActor @Sendable () -> ()>', '',
          '    func getter_3() -> Int {', '        return self.budget', '    }', '',
          '    func setter_4(_ newValue: Int) {', '        self.budget = newValue', '    }', '',
          '    func method_13(_ arg1: Int) -> Int {', '        if arg1 < 0 { return 0 }', '        return min(arg1, self.budget)', '    }', '}',
        ].join('\n')
        if (r.view === 'references') return { title:item.name, address:item.address, language:'text', text:`row ${r.offset}`, next:r.offset ? undefined : 128,total:138,status:'complete', warnings:[], related:[] }
        const asm = r.slice === '1' ? ['0x1000014c0   tbnz   x0, #63, 0x1000014d8','0x1000014c4   ldr    x8, [x20, #32]','0x1000014c8   cmp    x8, x0','0x1000014cc   csel   x0, x8, x0, lt','0x1000014d0   ret','0x1000014d8   mov    x0, #0','0x1000014dc   ret'].join('\n') : ['0x1000016f0   push   rbp','0x1000016f1   mov    rbp, rsp','0x1000016f4   test   rdi, rdi','0x1000016f7   js     0x100001720','0x1000016f9   mov    rax, [r13 + 0x20]','0x1000016fd   cmp    rdi, rax','0x100001700   cmovl  rax, rdi','0x100001704   pop    rbp','0x100001705   ret'].join('\n')
        return { title:item.name,address:item.address,language:r.view === 'declaration'?'Swift':'C',status:r.view === 'decompile'?'partial':'complete',warnings:[],related,fields,
          text:r.view === 'declaration' ? decl : r.view === 'assembly'?asm : 'uint64_t sub_1000016f0(uint64_t rdi) {\n    if ((int64_t)rdi < 0) return 0;\n    return *(uint64_t*)(r13 + 0x20);\n}',
          source:r.view === 'decompile'?'func method_13(_ arg1: Int) -> Int {\n    if arg1 < 0 { return 0 }\n    return min(arg1, self.budget)\n}':undefined }
      },
    }
  })
  await page.goto('/')
}

// Hold individual IPC calls until the test explicitly resolves them, even after navigation.
async function hold(page: Page, name: string, match: Partial<Request>) {
  await page.evaluate(gate => (window as any).waiting.push(gate), { name, match })
  const pending = () => page.waitForFunction(key => !!(window as any).pending[key], name)
  const release = async (reply: { error?: string; text?: string } = {}) => {
    await pending()
    await page.evaluate(({ name, reply }) => (window as any).pending[name](reply), { name, reply })
  }
  return { pending, release }
}

async function enter(page: Page) {
  await page.getByRole('button',{name:/打开文件/}).first().click()
  await page.getByRole('button',{name:'开始分析'}).click()
  await expect(page.getByRole('heading',{name:'函数列表'})).toBeVisible()
}
async function shot(page: Page, name: string) {
  if (process.env.SCREENSHOTS) {
    await page.evaluate(() => document.fonts.ready)
    await page.screenshot({path:`${process.env.SCREENSHOTS}/${name}.png`,animations:'disabled'})
  }
}
const drop = (page: Page, paths: string[]) => page.evaluate(paths => (window as any).drop(paths), paths)

test('progress is live, cancellable and monochrome even when motion is reduced',async ({page})=>{
  await page.emulateMedia({reducedMotion:'reduce'})
  await connect(page)
  const preparing = await hold(page, 'progress', { operation:'prepare' })
  await drop(page,['sample'])
  await page.getByRole('button',{name:'开始分析'}).click()
  await expect(page.getByText('步骤 2 / 4')).toBeVisible()
  await expect(page.getByText('核对架构')).toBeVisible()
  await expect(page.locator('.job-state .meter i')).toHaveCSS('background-image','none')
  const clock=page.locator('.job-state time')
  const first=await clock.innerText()
  await expect(clock).not.toHaveText(first)
  await shot(page,'progress')
  await page.getByRole('button',{name:'取消'}).click()
  await expect(page.locator('.job-state')).toHaveCount(0)
  await preparing.release({ error:'cancelled' })
  const [start, stop]: Request[] = await page.evaluate(() => (window as any).calls)
  expect(start.taskId).toBeGreaterThan(0)
  expect(stop).toEqual({ id:start.id, slice:start.slice, operation:'cancel', scope:'prepare', taskId:start.taskId })
})

test('a subroutine name links to code and back instead of an empty help popup',async ({page})=>{
  await connect(page)
  await page.evaluate(()=>{(window as any).bridge=true})
  await enter(page)
  await page.locator('.symbol').first().click()
  const call=page.locator('.lines button').filter({hasText:'sub_10000ace0'}).first()
  await call.hover(); await page.waitForTimeout(600)
  await expect(page.getByRole('tooltip')).toHaveCount(0)
  await call.click()
  await expect(page.locator('.lines')).toContainText('[super init]')
  await page.keyboard.press('Meta+[')
  await expect(page.locator('.lines')).toContainText('sub_10000ace0')
})

test('rapid history steps restore the clicked code link and discard late views', async ({page}) => {
  await connect(page)
  await page.evaluate(() => { (window as any).bridge = true })
  await enter(page)
  await page.locator('.symbol').first().click()
  const link = page.locator('.lines .jump').filter({ hasText:'sub_10000ace0' })
  const target = await hold(page, 'target', { operation:'view', view:'decompile' })
  await link.click()
  await target.pending()
  const origin = await hold(page, 'origin', { operation:'view', view:'decompile' })
  await page.keyboard.press('Meta+[')
  await origin.pending()
  await expect(page.locator('.pane .local-wait')).toBeVisible()
  await target.release({ text:'obsolete target' })
  await origin.release()
  await expect(link).toBeFocused()
  await page.keyboard.press('Meta+]')
  await expect(page.locator('.lines')).toContainText('[super init]')
  const twice = (key: string) => page.evaluate(key => {
    for (let i = 0; i < 2; ++i) window.dispatchEvent(new KeyboardEvent('keydown', { key, metaKey:true }))
  }, key)
  await twice('[')
  await expect(page.locator('.summary')).toBeVisible()
  await twice(']')
  await expect(page.locator('.lines')).toContainText('[super init]')
  await page.locator('.return-link').click()
  await expect(link).toBeFocused()
  await page.locator('.symbol').nth(1).click()
  await expect(page.getByLabel(/前进/)).toBeDisabled()
})

test('function ASM follows evidence both ways, keeps 64-bit PCs and scrolls past the render window', async ({page}) => {
  await page.setViewportSize({width:1480,height:850})
  await connect(page)
  await page.evaluate(() => { (window as any).compare = 'aligned' })
  await enter(page)
  await page.locator('.symbol').first().click()
  await expect(page.locator('.lines')).toContainText('selector')
  await page.locator('.parameter summary').click()
  await expect(page.locator('.parameter button')).toContainText('与 0x0 比较')
  const toggle = page.getByRole('button',{name:/ASM 对照/})
  await toggle.click()
  const left = page.locator('.pane').first()
  const right = page.getByRole('region',{name:'函数 ASM内容'})
  await expect(right.locator('.asm-pc').first()).toHaveText('0xf000000000000003')
  await expect(right.locator('.asm-hex').first()).toHaveText('90')
  const row = (n: number) => right.locator(`[data-line="${n}"]`)
  await left.locator('[data-line="1"] code').click()
  await expect(row(999)).toBeInViewport()
  await expect(right.locator('.selected')).toHaveCount(2)
  await expect(row(1000).locator('code')).toHaveText('0xf0000000000003eb  C3  ret')
  await row(1000).locator('.asm-pc').click()
  await expect(left.locator('.selected')).toContainText('return 2')
  await expect(page.locator('.breadcrumbs strong')).toContainText('title.getter')
  await page.getByText('查看原生').click()
  await expect(left.locator('.selected')).toContainText('return 2')
  await left.locator('[data-line="0"] code').click()
  await expect(right.locator('.selected')).toHaveCount(0)
  await row(998).click()
  await expect(left.locator('.selected')).toContainText('if (rdi)')
  await page.setViewportSize({width:920,height:600})
  await expect(page.locator('.panes.two.stacked')).toBeVisible()
  await page.locator('.symbol').nth(1).click()
  await expect(right.locator('.selected')).toHaveCount(0)
  await page.keyboard.press('Meta+[')
  await expect(row(998)).toHaveAttribute('aria-current','true')
  await expect(row(998)).toBeInViewport()
  await page.keyboard.press('Meta+j')
  await expect(right).toHaveCount(0)
})

test('LLDB workflow keeps the same function open from breakpoint through recorded snapshot replay',async ({page})=>{
  await connect(page)
  await page.evaluate(()=>{ const s=window as any; s.compare='aligned';s.traceEnabled=true })
  await enter(page)
  await page.locator('.symbol').first().click()
  const bar=page.getByRole('region',{name:'LLDB 调试'})
  const actions=()=>page.evaluate(()=>(window as any).calls.filter((r:Request)=>r.operation==='debug').map((r:Request)=>JSON.parse(r.query!).action))
  await expect(bar).toBeVisible()
  await expect(bar.getByRole('button',{name:'开始录制'})).toBeDisabled()
  expect(await actions()).not.toContain('launch')
  await bar.getByRole('button',{name:'启动 LLDB'}).click()
  const bp=page.getByRole('button',{name:'断点 0xf000000000000004',exact:true})
  await bp.click()
  await expect(bp).toHaveAttribute('aria-pressed','true')
  await bar.getByRole('button',{name:'继续到断点'}).click()
  await expect(bar).toContainText('已命中断点')
  await bar.getByRole('button',{name:'开始录制'}).click()
  await expect(bar).toContainText('2 步')
  await bar.getByRole('button',{name:/从快照模拟/}).click()
  await expect(bar).toContainText('录制和模拟一致')
  await expect(page.locator('.tabs button[aria-current]')).toHaveText('伪代码')
  await expect(page.locator('.pane').first()).toContainText('selector')
  expect((await actions()).filter((k:string)=>!['snapshot','list','get'].includes(k))).toEqual(['launch','breakpoint','continue','record','replay'])
  await page.getByRole('button',{name:'指令',exact:true}).click()
  await expect(bar).toHaveCount(0)
  await page.keyboard.press('Meta+[')
  await expect(bar.getByRole('button',{name:/从快照模拟/})).toBeEnabled()
  expect((await actions()).filter((k:string)=>k==='launch')).toHaveLength(1)
})

test('custom recordings may share one name and breakpoint, and only explicit redo replaces a recording',async ({page})=>{
  await connect(page)
  await page.evaluate(()=>{ const s=window as any; s.compare='aligned';s.traceEnabled=true })
  await enter(page)
  await page.locator('.symbol').first().click()
  const bar=page.getByRole('region',{name:'LLDB 调试'})
  const list=bar.getByLabel('录制列表')
  const record=async (label:string,redo=false,cancel=false)=>{
    await bar.getByLabel('录制名称').fill(label)
    await bar.getByRole('button',{name:redo?'重新录制':'启动 LLDB',exact:true}).click()
    await expect(bar).toContainText('已启动并暂停')
    await bar.getByRole('button',{name:'继续到断点'}).click()
    await expect(bar).toContainText('已命中断点')
    await bar.getByRole('button',{name:cancel?'结束调试':'开始录制'}).click()
    await expect(bar.getByRole('button',{name:'从快照模拟'})).toBeEnabled()
  }
  await bar.getByRole('button',{name:'在函数入口断点'}).click()
  await record('离线')
  const first=await list.inputValue()
  await record('离线')
  const second=await list.inputValue()
  expect(first).not.toBe(second)
  await expect(list.locator('option')).toHaveCount(2)
  await list.selectOption(first)
  await record('',true,true)
  await expect(list).toHaveValue(first)
  await expect(list.locator('option')).toHaveCount(2)
  await record('',true)
  await expect(list.locator('option')).toHaveCount(2)
  await expect(list).toHaveValue(first)
  await list.selectOption(second)
  await bar.getByRole('button',{name:'从快照模拟'}).click()
  await expect(bar).toContainText('录制和模拟一致')
  const commands=await page.evaluate(()=>(window as any).calls.filter((r:Request)=>r.operation==='debug').map((r:Request)=>JSON.parse(r.query!)))
  expect(commands.filter((v:any)=>v.action==='launch').map((q:any)=>q.recording??null)).toEqual([null,null,first,first])
  expect(commands.filter((v:any)=>v.action==='replay').at(-1).recording).toBe(second)
})

test('runtime import checks slice, entry and cited instructions before linking to ASM', async ({page}) => {
  await connect(page)
  await page.evaluate(() => { (window as any).compare='aligned' })
  await enter(page)
  await page.locator('.symbol').first().click()
  await page.getByRole('button',{name:/ASM 对照/}).click()
  const load=page.getByLabel('选择路径证据')
  const evidence = {binary_id:'a'.repeat(64),entry:'0xf000000000000003',records:2,live_records:1,
    text:'return observed_value(0x1234567)\n',origins:[{line:1,records:[[1,10,'0xf0000000000003eb']]}]}
  const send = (data:object) => load.setInputFiles({name:'evidence.json',mimeType:'application/json',buffer:Buffer.from(JSON.stringify(data))})
  await send({...evidence,binary_id:'b'.repeat(64)})
  await expect(page.getByText(/记录与当前切片/)).toBeVisible()
  await send({...evidence,entry:'0x800'})
  await expect(page.getByText(/记录与当前切片/)).toBeVisible()
  await send({...evidence,origins:[{line:1,records:[[0,0,'0xffff']]}]})
  await expect(page.getByText(/当前函数图以外/)).toBeVisible()
  await send(evidence)
  const left=page.getByRole('region',{name:'路径重建内容'})
  await expect(left).toContainText('导入 2 份记录')
  await expect(left.locator('button.jump')).toHaveCount(0)
  await left.getByText(/return observed_value/).click()
  await expect(page.locator('.pane').nth(1).locator('.selected')).toContainText('C3  ret')
  await page.getByRole('button',{name:'返回静态'}).click()
  await expect(page.locator('.pane').first()).toContainText('selector')
})

test('function ASM skips unaligned method lines and ignores late results from another function', async ({page}) => {
  await connect(page)
  await page.evaluate(() => { (window as any).compare = 'method' })
  await enter(page)
  await page.locator('.symbol').first().click()
  const late = await hold(page,'graph',{operation:'view',view:'assembly'})
  await page.getByRole('button',{name:/ASM 对照/}).click()
  await late.pending()
  await page.locator('.symbol').nth(1).click()
  await expect(page.getByText('原生行定位')).toBeVisible()
  await late.release({text:'wrong graph'})
  await expect(page.locator('.documents')).not.toContainText('wrong graph')
  await expect(page.locator('.line[data-linked]')).toHaveCount(0)
  await page.getByText('原生行定位').click()
  const code = page.locator('.pane').first()
  await code.locator('[data-line="2"]').click()
  await expect(page.locator('.pane').nth(1).locator('.selected code')).toContainText('C3  ret')
})

test('slice history preserves the raw pane, split, and exact assembly link across stale replies', async ({page}) => {
  await connect(page)
  await enter(page)
  await page.locator('.symbol').first().click()
  await page.getByText('查看原生').click()
  await page.keyboard.press('Meta+j')
  const arch = page.getByLabel('切换目标架构')
  const branch = page.locator('.pane').nth(1).getByRole('button', {name:'0x100001720', exact:true})
  const late = await hold(page, 'x86', { operation:'view', view:'decompile', slice:'0' })
  await branch.click()
  await late.pending()
  await arch.selectOption('1')
  await expect(arch).toHaveValue('1')
  await page.locator('.symbol').nth(1).click()
  await expect(page.locator('.lines')).toContainText('self.budget')
  await late.release({ text:'wrong slice' })
  await expect(page.locator('.lines')).toContainText('self.budget')
  await arch.selectOption('0')
  await expect(arch).toHaveValue('0')
  await expect(arch).toBeFocused()
  await expect(page.locator('.address')).toContainText('0x100001720')
  await expect(page.locator('.pane').first()).toContainText('uint64_t')
  await expect(page.locator('.code-scroll')).toHaveCount(2)
  await page.keyboard.press('Meta+[')
  await expect(branch).toBeFocused()
  await page.keyboard.press('Meta+f')
  await expect(page.locator('.pane').nth(1).locator('.find input')).toBeFocused()
  await arch.selectOption('1')
  await expect(arch).toHaveValue('1')
  await expect(page.locator('.breadcrumbs strong')).toContainText('title.setter')
  await expect(page.locator('.code-scroll')).toHaveCount(1)
  await expect(page.locator('.find')).toHaveCount(0)
})

test('cancelling prepare and export scopes each cancel to its own task and leaves reads alone', async ({page}) => {
  await connect(page)
  await page.evaluate(() => { (window as any).bridge = true })
  await enter(page)
  await page.locator('.symbol').first().click()
  const target = await hold(page, 'target', { operation:'view', slice:'0' })
  await page.locator('.lines .jump').click()
  await target.pending()
  const prepare = await hold(page, 'prepare', { operation:'prepare', slice:'1' })
  const arch = page.getByLabel('切换目标架构')
  await arch.focus()
  await arch.selectOption('1')
  await prepare.pending()
  await page.getByRole('button',{ name:'取消' }).click()
  await target.release()
  await expect(page.locator('.lines')).toContainText('[super init]')
  await prepare.release()
  await expect(arch).toHaveValue('0')
  await expect(arch).toBeFocused()
  const list = await hold(page, 'list', {operation:'list', query:'budget'})
  await page.getByLabel('筛选函数列表').fill('budget')
  await list.pending()
  const save = await hold(page, 'save', {operation:'export'})
  await page.getByRole('button', {name:'导出工程'}).click()
  await page.getByRole('button', {name:'选择保存位置'}).click()
  await save.pending()
  await page.keyboard.press('Escape')
  await expect(page.locator('dialog')).toHaveCount(0)
  await list.release()
  await save.release()
  await expect(page.locator('.symbol')).toHaveCount(3)
  await expect(page.locator('dialog')).toHaveCount(0)
  const requests: Request[] = await page.evaluate(() => (window as any).calls)
  const actions = requests.filter(r => r.operation === 'export' || (r.operation === 'prepare' && r.slice === '1'))
  expect(actions.map(r => r.operation)).toEqual(['prepare', 'export'])
  const progress = await page.evaluate(() => (window as any).progress)
  expect(progress).toMatchObject(requests.filter(r => r.operation === 'prepare' || r.operation === 'export')
    .map(({ id, slice, operation, taskId }) => ({ id, slice, operation, taskId })))
  expect(actions[0].taskId).toBeGreaterThan(0)
  expect(actions[1].taskId).toBeGreaterThan(actions[0].taskId!)
  expect(requests.filter(r => r.operation === 'cancel')).toEqual(actions.map(r => ({
    operation:'cancel', scope:r.operation, id:r.id, slice:r.slice, taskId:r.taskId,
  })))
  expect(requests.filter(r => r.operation === 'list' && r.query === 'budget')).toHaveLength(1)
  expect(requests.filter(r => r.operation === 'view' && r.item?.address === '0x10000ace0')).toHaveLength(1)
  const back = await hold(page, 'back', {operation:'view'})
  await page.keyboard.press('Meta+[')
  await back.pending()
  await page.keyboard.press('Meta+Shift+f')
  await expect(page.getByLabel('筛选函数列表')).toBeFocused()
  await back.release()
  await expect(page.locator('.lines')).toContainText('sub_10000ace0')
  await expect(page.getByLabel('筛选函数列表')).toBeFocused()
})

test('late cancellation of a slice cannot target its retry and leaving the file cancels all', async ({page}) => {
  await connect(page)
  await enter(page)
  const arch = page.getByLabel('切换目标架构')
  const first = await hold(page, 'first', { operation:'prepare', slice:'1' })
  const cancel = await hold(page, 'cancel', { operation:'cancel' })
  await arch.selectOption('1')
  await first.pending()
  await page.keyboard.press('Escape')
  await cancel.pending()
  const second = await hold(page, 'second', { operation:'prepare', slice:'1' })
  await arch.selectOption('1')
  await second.pending()
  await page.evaluate(() => {
    const state = window as any
    const [old, active] = state.progress.filter((p: any) => p.operation === 'prepare' && p.slice === '1')
    state.emitProgress({ ...active, stage:3, detail:'当前任务读取字符串' })
    state.emitProgress({ ...old, stage:4, detail:'过期任务已完成' })
    state.emitProgress({ ...active, stage:2, detail:'当前任务过期的第二步' })
  })
  await expect(page.locator('.job-state')).toContainText('当前任务读取字符串')
  await cancel.release()
  await first.release({error:'cancelled'})
  await expect(page.locator('.job-state')).toBeVisible()
  await second.release()
  await expect(arch).toHaveValue('1')
  await page.getByLabel('返回首页').click()
  await expect(page.locator('.welcome')).toBeVisible()
  const calls: Request[] = await page.evaluate(() => (window as any).calls)
  const [original, retry] = calls.filter(r => r.operation === 'prepare' && r.slice === '1')
  expect(retry.taskId).toBeGreaterThan(original.taskId!)
  expect(calls.filter(r => r.operation === 'cancel')).toEqual([
    { operation:'cancel', id:original.id, slice:'1', scope:'prepare', taskId:original.taskId },
    { operation:'cancel', id:retry.id, slice:'1' },
  ])
})

test('a second interrupted read stops at a manual retry and never replays an action', async ({page}) => {
  await connect(page)
  await enter(page)
  const first = await hold(page, 'first', { operation:'view' })
  const second = await hold(page, 'second', { operation:'view' })
  await page.locator('.symbol').first().click()
  await first.release({ error:'cancelled' })
  await second.release({ error:'cancelled' })
  const retry = page.locator('.pane').getByRole('button', { name:'重试' })
  await expect(retry).toBeVisible()
  const reads = () => page.evaluate(() => (window as any).calls.filter((r: Request) => r.operation === 'view').length)
  expect(await reads()).toBe(2)
  await retry.click()
  await expect(page.locator('.lines')).toContainText('self.budget')
  expect(await reads()).toBe(3)
  await page.keyboard.press('Meta+[')
  await expect(page.locator('.summary')).toBeVisible()
})

test('field search stays separate from getter and setter links and Back restores the exact button', async ({page}) => {
  await connect(page)
  await enter(page)
  await page.locator('.rail').getByRole('button', { name:'ObjC' }).click()
  await page.locator('.symbol').first().click()
  await page.locator('.member').filter({ hasText:'_budget' }).first().click()
  await expect(page.locator('.find input')).toHaveValue('_budget')
  await page.keyboard.press('Escape')
  const accessors = page.getByRole('group', { name:'_budget 的访问方法' })
  await expect(accessors.getByRole('button')).toHaveCount(2)
  for (const [name, id, operation] of [['budget','method:objc:0:0','读取'], ['setBudget:','method:objc:0:1','写入']]) {
    const button = accessors.getByRole('button', { name, exact:true })
    await expect(button).toHaveAttribute('title', new RegExp(operation + ' _budget'))
    await button.click()
    await expect(page.locator('.breadcrumbs strong')).toHaveText(name)
    await expect(page.locator('.lines')).toContainText('self.budget')
    const request = await page.evaluate(() => (window as any).calls.filter((r: Request) => r.operation === 'view').at(-1))
    expect(request).toMatchObject({ section:'objc', view:'decompile', slice:'0', item:{ kind:'method', name, id } })
    await page.keyboard.press('Meta+[')
    await expect(button).toBeFocused()
    await expect(page.locator('.lines')).toContainText('@interface Board')
  }
})

async function openMetadata(page: Page) {
  await connect(page)
  await enter(page)
  await page.evaluate(() => { (window as any).metadata = true })
  await page.locator('.rail').getByRole('button', { name:'Swift' }).click()
  await page.locator('.symbol').first().click()
  await expect(page.locator('.lines')).toContainText('Noncopyable runtime path')
}

test('Swift type evidence opens the two code sites and returns to the originating field', async ({page}) => {
  await openMetadata(page)
  const field = page.locator('.member.field').filter({ hasText:'pair' })
  await expect(field.locator('small')).toHaveCSS('white-space', 'normal')
  await field.click()
  await expect(page.locator('.find input')).toHaveValue('pair')
  await page.keyboard.press('Escape')
  const links = page.getByRole('group', { name:'pair 的访问方法与类型证据' })
  for (const [name, address] of [['类型访问器','0x100001250'], ['元数据辅助函数','0x100001280']]) {
    const button = links.getByRole('button', { name, exact:true })
    await expect(button).toHaveAttribute('title', /跳转到汇编/)
    await button.click()
    await expect(page.locator('.lines')).toContainText(address)
    const request = await page.evaluate(() => (window as any).calls.filter((r: Request) => r.operation === 'view').at(-1))
    expect(request).toMatchObject({ section:'swift', view:'assembly', slice:'0', item:{ kind:'instruction', address } })
    await expect(page.locator('.tabs').getByText('声明')).toHaveCount(0)
    await page.keyboard.press('Meta+[')
    await expect(button).toBeFocused()
  }
})

test('declaration links require evidence and instruction tabs never send declaration requests', async ({page}) => {
  await openMetadata(page)
  const lines = page.locator('.lines')
  // Descriptor, type record, offset slot and an unverified literal stay text.
  await expect(lines.locator('.jump')).toHaveText(['0x100001250', '0x100001280'])
  const accessor = lines.getByRole('button', {name:'0x100001250', exact:true})
  await accessor.click()
  await expect(lines).toContainText('push')
  const tabs = page.locator('.tabs')
  await expect(tabs.getByText('声明')).toHaveCount(0)
  await tabs.getByText('交叉引用').click()
  await expect(lines).toContainText('row 0')
  await expect(tabs.getByText('声明')).toHaveCount(0)
  await tabs.getByText('指令').click()
  await expect(lines).toContainText('push')
  const calls: Request[] = await page.evaluate(() => (window as any).calls.filter((r: Request) => r.operation === 'view'))
  expect(calls.slice(1).map(r => r.view)).toEqual(['assembly','references','assembly'])
  for (const r of calls.slice(1)) expect(r.item).toMatchObject({kind:'instruction', id:'metadata:0x100001250', address:'0x100001250'})
  for (let i = 0; i < 3; ++i) await page.keyboard.press('Meta+[')
  await expect(accessor).toBeFocused()
  await expect(tabs.getByText('声明')).toBeVisible()
})

test('declaration IMP links preserve method identity and shared overloads require a choice', async ({page}) => {
  await connect(page)
  await enter(page)
  const lines = page.locator('.lines')
  await page.locator('.rail').getByRole('button', { name:'ObjC' }).click()
  await page.locator('.symbol').first().click()
  const imp = lines.getByRole('button', {name:'0x100001310', exact:true})
  await imp.click()
  await expect(lines).toContainText('self.budget')
  const lastView = () => page.evaluate(() => (window as any).calls.filter((r: Request) => r.operation === 'view').at(-1))
  expect(await lastView()).toMatchObject({section:'objc', view:'decompile', item:{id:'method:objc:0:1', name:'setBudget:'}})
  await page.keyboard.press('Meta+[')
  await expect(imp).toBeFocused()
  // The unresolved selector resembles the verified setter's address.
  const unresolved = lines.getByRole('button', {name:'sub_100001310', exact:true})
  await unresolved.click()
  await expect(page.getByLabel('筛选函数列表')).toHaveValue('sub_100001310')
  await page.keyboard.press('Meta+[')
  await expect(unresolved).toBeFocused()
  await page.locator('.rail').getByRole('button', { name:'Qt' }).click()
  await page.locator('.symbol').first().click()
  await expect(lines).toContainText('select(QString)')
  await expect(lines.locator('.jump')).toHaveText(['select', 'select'])
  await lines.locator('.jump').first().click()
  await expect(page.getByLabel('筛选函数列表')).toHaveValue('select')
  await page.keyboard.press('Meta+[')
  await expect(lines.locator('.jump').first()).toBeFocused()
  await page.locator('.member').filter({hasText:'select(QString)'}).click()
  await expect(lines).toContainText('self.budget')
  expect(await lastView()).toMatchObject({section:'qt', view:'decompile', item:{id:'method:qt:0:1'}})
})

test('compact history restores the exact shared helper and respects dismissal while loading', async ({page}) => {
  await page.setViewportSize({width:920, height:600})
  await openMetadata(page)
  const inspector = page.getByRole('dialog', {name:'检查器'})
  const button = inspector.getByRole('group', {name:'other 的访问方法与类型证据'}).getByRole('button', {name:'元数据辅助函数'})
  await page.getByLabel('显示或隐藏检查器').click()
  for (const dismiss of [false,true]) {
    await button.click()
    await expect(inspector).toHaveCount(0)
    await expect(page.locator('.lines')).toContainText('push')
    const back = await hold(page, 'declaration', {operation:'view', view:'declaration'})
    await page.keyboard.press('Meta+[')
    await back.pending()
    await expect(inspector).toBeVisible()
    if (dismiss) {
      await page.keyboard.press('Escape')
      await expect(inspector).toHaveCount(0)
    }
    await back.release()
    await expect(page.locator('.lines')).toContainText('Noncopyable runtime path')
    if (dismiss) await expect(inspector).toHaveCount(0)
    else await expect(button).toBeFocused()
  }
})

test('optional Intel trace is explicit, preserves integer input precision and links only real steps', async ({page}) => {
  await connect(page)
  await page.evaluate(() => { (window as any).traceEnabled = true })
  await enter(page)
  await page.locator('.symbol').first().click()
  const tab = page.getByRole('button', {name:'模拟执行',exact:true})
  await tab.click()
  const panel = page.getByRole('region',{name:'Unicorn 单函数模拟'})
  const run = panel.getByRole('button',{name:'运行模拟'})
  const calls = () => page.evaluate(() => (window as any).calls.filter((r:Request) => r.operation === 'trace'))
  await expect(panel).toBeVisible()
  expect(await calls()).toHaveLength(0)
  await panel.getByLabel('RSI',{exact:true}).fill('18446744073709551616')
  await expect(run).toBeDisabled()
  await panel.getByLabel('RSI',{exact:true}).fill('9007199254740993')
  await panel.getByRole('button',{name:/私有缓冲区/}).click()
  await panel.getByLabel('缓冲区初值').fill('2')
  await expect(run).toBeDisabled()
  await panel.getByLabel('缓冲区初值').fill('2a 00')
  await run.click()
  await expect(panel).toContainText('已返回')
  await expect(panel.getByRole('region',{name:'步骤详情'})).toContainText('0x9000')
  const [req] = await calls()
  expect(JSON.parse(req.query)).toMatchObject({args:['0','9007199254740993','0','0','0','0'],steps:256,buffer:{arg:0,hex:'2a00'}})
  await panel.getByRole('button',{name:'下一步'}).click()
  await expect(panel).toContainText('返回调用方')
  await expect(panel.getByRole('button',{name:/0x700000040000/})).toHaveCount(0)
  await panel.getByRole('button',{name:/指令 2 · 查看汇编/}).click()
  await expect(page.locator('.tabs button[aria-current]')).toHaveText('指令')
  await page.locator('select[aria-label="切换目标架构"]').selectOption('1')
  await page.locator('.symbol').first().click()
  await expect(tab).toHaveCount(0)
  expect(await calls()).toHaveLength(1)
})

test('runtime path keeps original steps and hidden conditions in its offline record', async ({page}) => {
  await connect(page)
  await page.evaluate(() => { const s = window as any; s.traceEnabled = true; s.withPath = true })
  await enter(page)
  await page.locator('.symbol').first().click()
  await page.getByRole('button',{name:'模拟执行',exact:true}).click()
  await page.getByRole('button',{name:'运行模拟'}).click()
  await page.getByRole('button',{name:'路径伪代码'}).click()
  const path=page.getByRole('region',{name:'路径伪代码'})
  await expect(path).toContainText('仅本次模拟路径')
  await expect(path).toContainText('2 / 5')
  await expect(path).toContainText('仅观测')
  await path.getByRole('button',{name:'控制条件'}).click()
  await expect(path).not.toContainText('observed_branch')
  await path.getByRole('button',{name:/return read1/}).click()
  await expect(page.getByRole('region',{name:'步骤详情'})).toContainText('返回调用方')
  const download = page.waitForEvent('download')
  await page.getByRole('button',{name:'下载原始记录'}).click()
  const stream=await (await download).createReadStream()
  let json=''
  for await (const part of stream) json+=part.toString()
  const record=JSON.parse(json)
  expect(record.binaryId).toBe('a'.repeat(64))
  expect(record.slice).toBe('0')
  expect(record.trace.steps).toHaveLength(2)
  expect(record.trace.path.statements[1].derived).toBe(false)
  expect(json).not.toContain('/Samples/')
  await path.getByRole('button',{name:'指令轨迹'}).click()
  await expect(page.locator('.trace-instruction[aria-current=step]')).toHaveText('ret')
})

test('inferred bounds and large constants stay literal while field and native links work', async ({page}) => {
  await connect(page)
  await enter(page)
  const cases = [
    ['integer_ir', 'min(self->budget, 1048576)'],
    ['integer_cfg', 'min(self->budget, 1048576)'],
    ['swift_integer_cfg', 'max(arg1, self.budget)'],
    ['swift_constant_store_ir', 'self.budget = 1048576'],
  ]
  for (const [index, [basis, expression]] of cases.entries()) {
    await page.evaluate(b => { (window as any).scalar = b }, basis)
    await page.locator('.symbol').nth(index).click()
    const listing = page.locator('.lines').first()
    await expect(listing).toContainText(expression)
    await expect(listing.locator('button.jump')).toHaveCount(0)
    await listing.getByTitle('查找字段 budget').click()
    await expect(page.locator('.find input')).toHaveValue('budget')
    await page.keyboard.press('Escape')
    await page.getByRole('button', {name:'查看原生'}).click()
    await expect(listing.locator('button.jump').filter({hasText:'sub_10000ace0'})).toHaveCount(1)
    // New visits inherit the last mode. Restore the typed view before navigating.
    await page.locator('.source-swap').click()
    await expect(listing).toContainText(expression)
  }
})

test('type search selects a version before requesting declarations and never reuses another pack', async ({page}) => {
  await connect(page)
  await enter(page)
  await page.keyboard.press('Meta+Shift+k')
  await page.getByLabel('查找词条').fill('String')
  const packs = page.getByLabel('资料来源')
  await packs.selectOption('SDKs/Apple/MacOSX15.sdk')
  await expect(page.locator('.docs')).toContainText('MacOSX15.sdk')
  await packs.selectOption('SDKs/Apple/MacOSX16.sdk')
  await expect(page.locator('.docs')).toContainText('MacOSX16.sdk')
  await expect(page.locator('.docs')).not.toContainText('MacOSX15.sdk')
  await packs.selectOption('Libraries/Qt/6.8.1/macos')
  await expect(page.locator('.no-doc')).toContainText('未找到')
  await packs.selectOption('')
  await expect(page.locator('.docs')).toContainText('Swift 标准库')
})

test('browser mode makes no claims of native analysis', async ({page}) => {
  await page.goto('/')
  await expect(page.getByText('浏览器预览',{exact:true})).toBeVisible()
  await expect(page.getByRole('button',{name:'打开文件'})).toHaveCount(0)
})

test('drop, slices, fields, split, export and history', async ({page}) => {
  const errors: string[] = []
  page.on('pageerror', error => errors.push(error.message))
  await connect(page)
  await expect(page.getByText('拖入文件，开始分析')).toBeVisible()
  await shot(page,'welcome')
  await drop(page,['bad','other']); await expect(page.getByRole('alert')).toContainText('一次')
  await drop(page,['bad']); await expect(page.getByRole('alert')).toContainText('无法识别')
  await drop(page,['sample']); await expect(page.getByRole('dialog')).toBeVisible()
  await page.getByText('arm64',{exact:true}).click()
  await page.getByRole('button',{name:'开始分析'}).click()
  await expect(page.getByLabel('切换目标架构')).toHaveValue('1')
  await shot(page,'overview')
  await page.getByRole('button',{name:'Swift',exact:true}).click()
  await page.locator('.symbol').first().click()
  await expect(page.locator('.lines')).toContainText('self.budget')
  await shot(page,'workbench')
  await page.locator('[data-word="Double"]').first().hover()
  await page.locator('.navigator').first().evaluate(el => el.dispatchEvent(new Event('scroll')))
  // Chrome can deliver a queued pane scroll after the pointer has settled on the token.
  await page.locator('.pane').first().evaluate(el => el.dispatchEvent(new Event('scroll')))
  await expect.poll(() => page.evaluate(() => (window as any).helpCalls?.at(-1)?.name)).toBe('Swift.Double')
  await expect(page.getByRole('tooltip')).toHaveCount(0)
  await page.locator('[data-word="String"]').first().hover()
  await expect(page.getByRole('tooltip')).toContainText('struct String')
  expect(await page.evaluate(() => (window as any).helpCalls.at(-1))).toMatchObject({ name:'Swift.String', arch:'arm64' })
  await expect(page.getByRole('tooltip')).toContainText('大小 16 B')
  await expect(page.getByRole('tooltip')).toContainText('arm64')
  await shot(page,'type-help')
  await page.keyboard.press('Escape')
  await expect(page.getByRole('tooltip')).toHaveCount(0)
  await page.keyboard.press('Meta+Shift+k')
  await page.getByLabel('查找词条').fill('SwiftUnknown')
  await expect(page.locator('.no-doc')).toContainText('未找到')
  await page.getByLabel('查找词条').fill('String')
  await expect(page.locator('.docs')).toContainText('Swift 标准库')
  await page.keyboard.press('Escape')
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await page.locator('.member').filter({hasText:'budget'}).first().click()
  await expect(page.locator('.find input')).toHaveValue('budget')
  await page.keyboard.press('Escape')
  await page.locator('.member').filter({hasText:'value'}).first().click()
  await expect(page.getByText('查看原生')).toBeVisible()
  await page.getByText('查看原生').click()
  await expect(page.locator('.lines')).toContainText('uint64_t')
  await page.getByRole('button',{name:'近源码',exact:true}).click()
  await page.getByLabel(/并排查看指令/).click()
  await page.getByLabel('切换至深色模式').click()
  await expect(page.locator('.pane').last()).toContainText('csel')
  await shot(page,'split')
  await page.setViewportSize({width:920,height:600})
  await shot(page,'narrow')
  await page.getByLabel(/后退/).click()
  await expect(page.locator('.symbol[aria-current]')).toContainText('TrailBook.Board')
  await expect(page.locator('dialog .member').filter({hasText:'value'})).toBeFocused()
  await page.keyboard.press('Escape')
  await page.getByLabel('切换目标架构').selectOption('0')
  await expect(page.getByLabel('切换目标架构')).toHaveValue('0')
  await page.getByRole('button',{name:'导出工程'}).click()
  await page.getByRole('button',{name:'选择保存位置'}).click()
  await expect(page.getByText('/Tests/TrailBook-swift')).toBeVisible()
  await page.keyboard.press('Escape')
  await page.getByLabel('返回首页').click()
  await expect(page.locator('.recent-row')).toHaveCount(1)
  await shot(page,'recent')
  await page.getByText('清空记录').click()
  await expect(page.locator('.recent-row')).toHaveCount(0)
  expect(errors).toEqual([])
})

test('cancel invalidates a late response, rapid filter, keyboard and marks', async ({page}) => {
  await connect(page)
  const opening = await hold(page, 'opening', { operation:'prepare' })
  await page.keyboard.press('Meta+o'); await page.getByRole('button',{name:'开始分析'}).click()
  await opening.pending()
  await page.getByRole('button',{name:'取消'}).click()
  await expect(page.getByText('拖入文件，开始分析')).toBeVisible()
  await enter(page)
  await opening.release()
  await page.getByLabel('下一页').click()
  await expect(page.locator('.navigator footer')).toContainText('76')
  await page.getByLabel('上一页').click()
  const q=page.getByLabel('筛选函数列表')
  const search = await hold(page, 'search', { operation:'list', query:'slow' })
  await q.fill('slow')
  await search.pending()
  await q.fill('budget')
  await expect(page.locator('.symbol')).toHaveCount(3)
  await search.release()
  await expect(page.locator('.symbol')).toHaveCount(3)
  await q.press('ArrowDown');await page.keyboard.press('Enter')
  await expect(page.locator('.symbol[aria-current]')).toContainText('budget')
  await page.keyboard.press('Meta+d')
  await page.getByRole('button',{name:'书签',exact:true}).click()
  await expect(page.locator('.symbol')).toHaveCount(1)
  await page.keyboard.press('Meta+k')
  await page.getByRole('textbox',{name:'快速跳转'}).fill('0x1000016f0')
  await page.keyboard.press('Enter')
  await expect(page.locator('.breadcrumbs strong')).toContainText('0x1000016f0')
  await page.getByRole('button', {name:'交叉引用'}).click()
  await expect(page.locator('.member')).toHaveCount(0)
  await page.getByLabel('下一页关联').click()
  await expect(page.locator('.lines')).toContainText('row 128')
  await page.getByLabel('上一页关联').click()
  await expect(page.locator('.lines')).toContainText('row 0')
  await page.keyboard.press('Meta+b')
  await page.keyboard.press('Meta+Shift+f')
  await expect(page.getByLabel('筛选函数列表')).toBeFocused()
  await expect(page.getByLabel('复制 ID')).toBeVisible()
  await page.locator('.rail').getByRole('button',{name:'Swift'}).click()
  await page.locator('.symbol').first().click()
  await expect(page.locator('.member')).toHaveCount(20)
  await page.locator('.rail').getByRole('button',{name:'Qt'}).click()
  await expect(page.locator('.member')).toHaveCount(0)
})
