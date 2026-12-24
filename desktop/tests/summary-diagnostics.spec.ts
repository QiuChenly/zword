import { expect, test, type Page } from '@playwright/test'

const engineWarnings = [
  'invalid Mach-O symbol names skipped',
  'control flow enters a previously decoded instruction',
  'control flow has unresolved successors',
  'direct call target is outside Mach-O discovery code ranges or unrepresentable',
  'indirect calls have unresolved targets',
  'instruction overlaps a previously decoded instruction',
  'reachable instruction is invalid or truncated',
  'undecoded gaps that decode as code were decoded speculatively',
  'function_index_partial',
]

async function openSummary(page: Page, warnings: string[]) {
  await page.addInitScript(messages => {
    const state = window as any
    state.isTauri = true
    state.__TAURI_INTERNALS__ = {
      metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
      transformCallback: () => 1,
      async invoke(command: string, args: any) {
        if (command.startsWith('plugin:event|')) return 1
        if (command === 'type_packs') return []
        if (command === 'open_input') return { id: 'sample', name: 'Sample', size: 512, path: '/Sample', slices: [] }
        if (command === 'analyze' && args.request.operation === 'prepare') return {
          binaryId: 'f'.repeat(64), arch: 'arm64', format: 'macho', status: messages.length ? 'partial' : 'ready',
          counts: { functions: 42 }, warnings: messages,
        }
        if (command === 'analyze' && args.request.operation === 'list') return { items: [], total: 0 }
        throw new Error(`Unexpected call ${command}`)
      },
    }
  }, warnings)
  await page.goto('/')
  await page.getByRole('button', { name: /^打开文件/ }).click()
  await expect(page.getByRole('heading', { name: '浏览映像' })).toBeVisible()
}

test('概览按影响折叠诊断，键盘展开后可逐条核对原文', async ({ page }) => {
  await openSummary(page, engineWarnings)
  const panel = page.getByRole('region', { name: '分析提示' })
  await expect(panel.getByRole('heading')).toContainText('9 条诊断')
  const toggles = panel.locator('summary')
  await expect(toggles).toHaveText([
    '函数搜索和交叉引用可能有遗漏1 条', '部分调用或跳转的目标未确定3 条', '部分指令需要核对4 条', '部分符号名已跳过1 条',
  ])
  await expect(panel.locator('details[open]')).toHaveCount(0)
  await toggles.first().focus()
  for (const [i, indices] of [[8], [2, 3, 4], [1, 5, 6, 7], [0]].entries()) {
    if (i) await page.keyboard.press('Tab')
    await expect(toggles.nth(i)).toBeFocused()
    const group = panel.locator('details').nth(i)
    await page.keyboard.press('Enter')
    await expect(group.locator('ul')).toBeVisible()
    await expect(group.locator('code')).toHaveText(indices.map(index => engineWarnings[index]))
    await expect(group.locator('p')).toHaveText(indices.map(() => /[一-鿿]/))
    await page.keyboard.press('Space')
    await expect(group.locator('ul')).toBeHidden()
  }
})

test('窄屏深色模式下未知诊断逐条保留，映像信息也能展开', async ({ page }) => {
  await page.setViewportSize({ width: 740, height: 620 })
  const unknown = ['function_index_partial (new)', '<em>未识别</em>\n' + 'x'.repeat(310), '__proto__']
  await openSummary(page, unknown)
  await page.getByRole('button', { name: '切换至深色模式' }).click()
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark')
  const panel = page.getByRole('region', { name: '分析提示' })
  await panel.locator('summary').click()
  await expect(panel.locator('summary')).toContainText('其他诊断')
  expect(await panel.locator('code').allTextContents()).toEqual(unknown)
  await expect(panel.locator('em, p')).toHaveCount(0)
  expect(await panel.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true)
  await page.getByRole('button', { name: '部分解析' }).click()
  const modal = page.getByRole('dialog').getByRole('region', { name: '分析提示' })
  await expect(modal.locator('details[open]')).toHaveCount(0)
  await modal.locator('summary').click()
  await expect(modal.locator('ul')).toBeVisible()
  expect(await modal.locator('code').allTextContents()).toEqual(unknown)
})

test('无诊断时概览不显示提示区', async ({ page }) => {
  await openSummary(page, [])
  await expect(page.getByRole('region', { name: '分析提示' })).toHaveCount(0)
})
