import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { mockDbRoutes } from './db-mock';
import { expectNoHorizontalOverflow, expectFullyInViewport } from './helpers';

test.use({ serviceWorkers:'block' });

for (const scheme of ['light','dark'] as const) {
  test('Production fixture, JSON roving selection and editor height · ' + scheme, async ({page}, info) => {
    test.skip(info.project.name !== 'desktop-browser', 'Explicit size and keyboard matrix');
    const {ctx,base} = await apiCtx();
    const workspace = await seedWorkspace(ctx,base);
    const name = 'Orders ' + scheme;
    const response = await ctx.post(base + '/api/v1/workspaces/' + workspace + '/connections', {data:{
      name, kind:'mysql', params:{host:'127.0.0.1',port:9,user:'mock',db:'shop'}, environment:'prod',
    }});
    expect(response.ok()).toBeTruthy();
    const {id} = await response.json();
    await ctx.dispose();
    await page.setViewportSize({width:1280,height:800});
    await page.emulateMedia({colorScheme:scheme,reducedMotion:'reduce'});
    await mockDbRoutes(page,id);
    const sql = 'SELECT id, status, meta FROM shop.orders ORDER BY id';
    const runs:number[]=[];
    await page.route(new RegExp('/connections/' + id + '/db/query$'), async route => {
      const body = route.request().postDataJSON();
      expect(body.statement).toBe(sql);
      const offset=body.offset ?? 0;
      runs.push(offset);
      await route.fulfill({json:{
        columns:[{name:'id',type_hint:'BIGINT'},{name:'status',type_hint:'VARCHAR'},{name:'meta',type_hint:'JSON'}],
        rows:Array.from({length:100},(_,r)=>[offset+r+1,r%2?'pending':'shipped',{items:[r,null,'']}]),
        stats:{row_count:100,duration_ms:16},truncated:offset===0,auto_limited:100,
      }});
    });
    await page.addInitScript(({workspace,scheme})=>{
      localStorage.setItem('otto_workspace',workspace);
      localStorage.setItem('otto_scheme',scheme);
      localStorage.setItem('otto_rail_expanded','0');
      let copied='';
      Object.defineProperty(navigator,'clipboard',{configurable:true,value:{
        writeText: async (s:string)=>{copied=s;}, readText:async()=>copied,
      }});
    },{workspace,scheme});
    await page.goto('/#/database');
    await page.locator('.conn-row[data-connection-id="'+id+'"] .tr-title').dblclick();
    const editor=page.locator('.qe-edit .cm-content');
    await editor.click();
    await page.keyboard.press('ControlOrMeta+A');
    await page.keyboard.insertText(sql);
    await page.keyboard.press('Escape');
    await page.locator('.btn.small.primary',{hasText:'Run'}).first().click();
    const cell=page.locator('.grid tbody td.cell.json').first();
    const grid=page.locator('.grid-scroll');
    const chip=page.getByTestId('db-guard-chip');
    await expect(cell).toBeVisible();
    await expect(chip).toContainText('Production');
    await expectFullyInViewport(page,chip,'Environment');
    const visible = () => grid.evaluate(el=>{
      const top=el.querySelector('thead')!.getBoundingClientRect().bottom;
      return [...el.querySelectorAll('td.json')].filter(td=>td.getBoundingClientRect().top>=top && td.getBoundingClientRect().bottom<=el.getBoundingClientRect().bottom).length;
    });
    await expect(page.locator('.qe-edit')).toHaveCSS('height','100px');
    const current=await visible();
    await page.locator('.qe-edit').evaluate(el=>{el.style.height='132px';});
    const previous=await visible();
    await page.locator('.qe-edit').evaluate(el=>{el.style.height='100px';});
    console.log(scheme,{previous,current});
    expect(current).toBeGreaterThan(previous);
    await cell.click();
    await expect(page.locator('.cell-viewer')).toHaveCount(0);
    await page.keyboard.press('ControlOrMeta+C');
    await expect.poll(()=>page.evaluate(()=>navigator.clipboard.readText())).toBe('{"items":[0,null,""]}');
    await page.keyboard.press('Shift+ArrowDown');
    await expect(page.locator('td.in-range')).toHaveCount(2);
    await page.keyboard.press('Escape');
    await page.keyboard.press('Enter');
    await expect(page.locator('.cell-viewer')).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(grid).toBeFocused();
    await expect(page.locator('td.kbd-focus')).toHaveAttribute('data-r','1');
    await cell.hover();
    await cell.locator('.cell-expand').click();
    await expect(page.locator('.cell-viewer')).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(grid).toBeFocused();
    await expect(cell).toHaveClass(/kbd-focus/);
    await expectNoHorizontalOverflow(page);
    await page.screenshot({path:process.env.DB_EVIDENCE ? process.env.DB_EVIDENCE+'/db-'+scheme+'.png' : info.outputPath('db-'+scheme+'.png')});
    const selected = page.getByRole('checkbox',{name:'Select row 1',exact:true});
    await expect(page.locator('.th-pk').first()).toBeVisible();
    await selected.check();
    await page.getByRole('button',{name:'Next page',exact:true}).click();
    await expect(page.locator('.pg-range')).toHaveText('rows 101–200');
    await expect(selected).not.toBeChecked();
    await expect(page.locator('.th-pk').first()).toBeVisible();
    expect(runs).toEqual([0,100]);
    for (const width of [560,390]) {
      await page.setViewportSize({width,height:844});
      await expectFullyInViewport(page,chip,'Narrow environment');
      await expectNoHorizontalOverflow(page);
      if (width===390 && process.env.DB_EVIDENCE) await page.screenshot({path:process.env.DB_EVIDENCE+'/db-phone-'+scheme+'.png'});
    }
    await page.setViewportSize({width:1280,height:800});
    await page.getByRole('button',{name:'Previous page',exact:true}).click();
    await expect(page.locator('.pg-range')).toHaveText('rows 1–100');
    await expect(selected).toBeChecked();
    expect(runs).toEqual([0,100,0]);
  });
}
