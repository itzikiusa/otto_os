import {test,expect,type Page} from '@playwright/test';
import {apiCtx,seedWorkspace} from './seed';
import {openApiEditor} from './helpers';

async function setScript(page: Page, code: string, post=false) {
  await page.locator('.builder').getByRole('tab',{name:/^Scripts(?: \d+)?$/}).click();
  const editor=page.locator('.script-block').nth(post?1:0).locator('.cm-content');
  await editor.click(); await editor.press('ControlOrMeta+a'); await editor.fill(code);
}

test('infinite interactive scripts stay cancellable without freezing the page', async ({page},info)=>{
  test.skip(info.project.name!=='desktop-browser','desktop browser only');
  const {ctx,base}=await apiCtx();
  try {
    const ws=await seedWorkspace(ctx,base);
    await page.addInitScript(id=>{localStorage.setItem('otto_workspace',id);localStorage.setItem('otto_firstrun_dismissed','1');},ws);
    // The interpreter can exhaust its step budget before Playwright clicks.
    // Hold only the marked fixture replies, so the real worker, Stop action
    // and five-second deadline can be exercised independently of CPU speed.
    await page.addInitScript(() => {
      Worker.prototype.postMessage = new Proxy(Worker.prototype.postMessage, {
        apply(send, worker: Worker, args) {
          const input = args[0];
          if ((input?.kind === 'pre' || input?.kind === 'post') && input.code?.trim() === 'while(true){}') {
            worker.onmessage = () => { document.documentElement.dataset.pendingReply = input.kind; };
          }
          return Reflect.apply(send, worker, args);
        },
      });
    });
    let sends=0;
    await page.route('**/api/v1/workspaces/*/api-client/execute',route=>{sends++;return route.fulfill({json:{status:200,status_text:'OK',headers:[],body:'{"ok":true}',duration_ms:1,size_bytes:11}});});
    // The page opens on a saved request, which may be one of another spec with a script in another language.
    await openApiEditor(page);await page.getByRole('button',{name:'New request',exact:true}).click();await page.getByLabel('Request URL').fill('https://example.test/worker');
    await setScript(page,'while(true){}');
    await page.locator('.builder').getByRole('button',{name:'Send',exact:true}).click();
    const cancel=page.getByTitle('Stop the in-flight request');
    await expect(cancel).toBeVisible();
    // The browser can service a frame and a user action while the reply is pending.
    await page.evaluate(()=>new Promise<void>(resolve=>requestAnimationFrame(()=>resolve())));
    await expect(page.locator('html')).toHaveAttribute('data-pending-reply', 'pre');
    await cancel.click();
    await expect(page.locator('.builder').getByRole('button',{name:'Send',exact:true})).toBeEnabled();
    expect(sends).toBe(0);
    // Without Cancel, a missing reply triggers the production deadline.
    await page.locator('.builder').getByRole('button',{name:'Send',exact:true}).click();
    await expect(cancel).toBeVisible();
    await expect(page.locator('.builder').getByRole('button',{name:'Send',exact:true})).toBeEnabled({timeout:10000});
    await expect(page.getByText(/Script timed out after 5 seconds/).first()).toBeVisible();
    expect(sends).toBe(0);
    // Unmodified worker reply: a runaway loop must also hit its own step limit.
    await setScript(page,'while (true) {}');
    await page.locator('.builder').getByRole('button',{name:'Send',exact:true}).click();
    await expect(page.getByText(/Script step budget exceeded/).first()).toBeVisible();
    expect(sends).toBe(0);
    await setScript(page,"pm.request.method='POST'; pm.environment.set('next','ready')");
    await page.locator('.builder').getByRole('button',{name:'Send',exact:true}).click();
    await expect.poll(()=>sends).toBe(1);
    await expect(page.locator('.builder').getByRole('button',{name:'Send',exact:true})).toBeEnabled();
    await setScript(page,'',false);await setScript(page,'while(true){}',true);
    await page.locator('.builder').getByRole('button',{name:'Send',exact:true}).click();
    await expect.poll(()=>sends).toBe(2);await expect(cancel).toBeVisible();
    await expect(page.locator('html')).toHaveAttribute('data-pending-reply', 'post');
    await cancel.click();await expect(page.locator('.builder').getByRole('button',{name:'Send',exact:true})).toBeEnabled();
  } finally {await ctx.dispose();}
});
