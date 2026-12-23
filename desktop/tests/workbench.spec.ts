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
          return { arch:r.slice === '0' ? 'x86_64':'arm64',format:'Mach-O',binaryId:'a'.repeat(64),status:'ready',counts:{functions:95,swift:13,segments:6},warnings:[],entry:address(0) }
        }
        if (r.operation === 'export') return '/Tests/TrailBook-swift'
        if (r.operation === 'list') {
          if (r.query === 'slow') return { items:[items[0]], total:1 }
          const all = r.section === 'functions' ? items : types.map((name,i) => ({id:String(i),name,kind:r.section,address:address(i)}))
          const result = all.filter(item => item.name.includes(r.query || ''))
          const first = r.offset ?? 0, last = first + (r.limit || 75)
          return { items:result.slice(first,last), total:result.length, next:last < result.length ? last : undefined }
        }
        const item = r.item!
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
          return { title:item.name, language:'objective-c', status:'complete', text:'@interface Board { int _budget; }\n@end',
            fields:[{ kind:'field', id:'field:objc:0:0', name:'_budget', detail:'int · +0x10', accessors }], related:accessors }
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
