import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { mockDbRoutes, seedMockDbConnection } from './db-mock';
import { heapAfterGC } from './perf';

test.use({serviceWorkers:'block'});

test('a million rows through the pager fit a retained heap budget and Stop preserves the page', async ({page},info) => {
  test.skip(info.project.name !== 'desktop-browser','Chromium heap measurement');
  test.setTimeout(180_000);
  const {ctx,base}=await apiCtx();
  const workspace=await seedWorkspace(ctx,base);
  const id=await seedMockDbConnection(ctx,base,workspace,'Budget fixture');
  await ctx.dispose();
  await page.setViewportSize({width:1280,height:800});
  await page.addInitScript(ws => {
    localStorage.setItem('otto_workspace',ws);
    localStorage.setItem('otto_db_row_limit','10000');
    localStorage.setItem('otto.db.resultBudgetMB','32');
  },workspace);
  await mockDbRoutes(page,id);
  const total=1_000_000;
  const size=10_000;
  const sql='SELECT id, status, meta FROM shop.orders ORDER BY id';
  let requested=0;
  let blocked='';
  let canceled='';
  let unblock!:()=>void;
  const gate = new Promise<void>(resolve=>{ unblock=resolve; });
  await page.route(new RegExp('/connections/'+id+'/db/query$'),async route=>{
    const body=route.request().postDataJSON();
    expect(body.statement).toBe(sql);
    expect(body.max_rows).toBe(size);
    if (requested===total) {
      blocked=body.query_id;
      await gate;
      return route.abort().catch(()=>{});
    }
    const start=body.offset ?? 0;
    expect(start).toBe(requested);
    requested+=size;
    await route.fulfill({json:{
      columns:[{name:'id'},{name:'status'},{name:'meta'}],
      rows:Array.from({length:size},(_,i)=>[start+i+1,null,{values:[i,null,'']}]),
      stats:{row_count:size,duration_ms:10}, auto_limited:size, truncated:requested<total,
    }});
  });
  await page.route(new RegExp('/connections/'+id+'/db/cancel$'),async route=>{
    canceled=route.request().postDataJSON().query_id;
    await route.fulfill({json:{status:'aborted'}});
  });
  await page.goto('/#/database');
  await page.locator('.conn-row[data-connection-id="'+id+'"] .tr-title').dblclick();
  const editor=page.locator('.qe-edit .cm-content');
  await editor.click();
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.insertText(sql);
  await page.keyboard.press('Escape');
  const baseline=await heapAfterGC(page);
  const ceiling=64*1024*1024;
  let peak=0;
  await page.locator('.btn.small.primary',{hasText:'Run'}).first().click();
  const first=page.locator('.grid tbody td.cell').first();
  const next=page.getByRole('button',{name:'Next page',exact:true});
  for(let offset=0;offset<total;offset+=size) {
    if (offset) await next.click();
    await expect(first).toHaveText(String(offset+1));
    if (requested===size || requested%100_000===0) {
      const growth=await heapAfterGC(page)-baseline;
      peak=Math.max(peak,growth);
      console.log('Retained JS heap growth',{requested,growth,ceiling});
      expect(growth).toBeLessThan(ceiling);
    }
  }
  expect(requested).toBe(total);
  expect(peak).toBeGreaterThan(0);
  await page.getByRole('button',{name:'Previous page',exact:true}).click();
  try {
    await expect.poll(()=>blocked).not.toBe('');
    const start=performance.now();
    await page.locator('.qe-stop').click();
    await expect(page.locator('.run-notice')).toContainText('may still finish',{timeout:3000});
    console.log('Stop to server response (ms)', performance.now()-start);
    expect(canceled).toBe(blocked);
    await expect(first).toHaveText(String(total-size+1));
  } finally { unblock(); }
});
