import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { mockDbRoutes, seedMockDbConnection } from './db-mock';
import { expectNoHorizontalOverflow, pickMenuItem } from './helpers';

test.use({ serviceWorkers: 'block' });
for (const scheme of ['light','dark'] as const) {
  test('PostgreSQL measurement and transaction require explicit actions · ' + scheme, async ({page},info) => {
    test.skip(info.project.name !== 'desktop-browser','Desktop SQL workflow');
    const {ctx,base}=await apiCtx();
    const workspace=await seedWorkspace(ctx,base);
    const id=await seedMockDbConnection(ctx,base,workspace,'Stale statistics '+scheme,'postgres');
    await ctx.dispose();
    await page.setViewportSize({width:1280,height:800});
    await page.addInitScript(({workspace,scheme})=>{
      localStorage.setItem('otto_workspace',workspace);
      localStorage.setItem('otto_scheme',scheme);
    },{workspace,scheme});
    await mockDbRoutes(page,id,{engine:'postgres'});
    await page.route('**/api/v1/access/connection/'+id+'/capabilities*',route=>route.fulfill({json:{
      kind:'connection',resource_id:id,user_id:'root',child:null,mode:'legacy',operations:{},
    }}));
    const sql='SELECT * FROM orders WHERE status = \'paid\'';
    const updates=["UPDATE orders SET status='packed' WHERE id=1","UPDATE orders SET status='ready' WHERE id=1"];
    const actions:string[]=[];
    const queries:string[]=[];
    const lookups:unknown[]=[];
    await page.route(new RegExp('/connections/'+id+'/db/search-objects$'),route=>route.fulfill({json:{
      hits:['shop','public'].map(schema=>({schema,kind:'table',name:'orders',path:'schema:'+schema+'/table:orders'})),
      scanned:2, truncated:false, supported:true,
    }}));
    await page.route(new RegExp('/connections/'+id+'/db/query$'), async route=>{
      const request = route.request().postDataJSON();
      if (request.statement === 'SHOW search_path') {
        lookups.push(request);
        return route.fulfill({json:{columns:[{name:'search_path'}],rows:[['shop, public']],truncated:false,stats:{row_count:1,duration_ms:1}}});
      }
      queries.push(route.request().postData() ?? '');
      await route.fulfill({status:400,json:{message:'unexpected ordinary query'}});
    });
    await page.route(new RegExp('/connections/'+id+'/db/postgres-workspace$'),async route=>{
      const request=route.request().postDataJSON();
      actions.push(request.action);
      if (request.action==='measure') {
        expect(request.statement).toBe(sql);
        const plan=(node:string,measured:boolean)=>({
          engine:'postgres',root:{op:node},
          raw:[{Plan:{'Node Type':'Hash Join','Plan Rows':3,'Actual Rows':measured?303:undefined,
            Plans:[{'Node Type':node,'Plan Rows':3,'Actual Rows':measured?3:undefined}]}}],
        });
        return route.fulfill({json:{estimated:plan('Seq Scan',false),observed:plan('Index Scan',true)}});
      }
      if (request.action==='begin') return route.fulfill({json:{transaction:'fixture',ttl_seconds:120}});
      expect(request.transaction).toBe('fixture');
      if (request.action==='run') {
        expect(request.statement).toBe(updates[actions.length-3]);
        return route.fulfill({json:{result:{columns:[],rows:[],rows_affected:1,truncated:false,stats:{row_count:0,duration_ms:2}}}});
      }
      expect(request.action).toBe('rollback');
      return route.fulfill({json:{closed:true}});
    });
    await page.goto('/#/database');
    await page.locator('.conn-row[data-connection-id="'+id+'"] .tr-title').dblclick();
    await expect(page.locator('.btn.small.primary',{hasText:'Run'}).first()).toBeEnabled();
    await page.locator('.tree-search-input').fill('orders');
    await expect(page.locator('.hit')).toHaveCount(2);
    expect(lookups).toHaveLength(0);
    await page.getByRole('button',{name:'Show search path'}).click();
    await expect(page.getByText('First match wins · shop, public')).toBeVisible();
    expect(lookups).toEqual([expect.objectContaining({statement:'SHOW search_path',read_only:true})]);
    if (process.env.DB_EVIDENCE) await page.screenshot({path:process.env.DB_EVIDENCE+'/db-search-'+scheme+'.png'});
    await page.getByRole('button',{ name:'Clear filter', exact:true }).click();
    await page.locator('.qe-edit .cm-content').click();
    await page.keyboard.press('ControlOrMeta+A');
    await page.keyboard.insertText(sql);
    await page.keyboard.press('Escape');
    const menu=()=>page.getByTestId('page-header').getByRole('button',{name:'More actions'}).click();
    await pickMenuItem(page,menu,'Compare estimated and measured plans…');
    const panel=page.locator('.workspace').filter({has:page.getByRole('button',{name:'Measure query'})});
    await expect(panel).toBeVisible();
    expect(actions).toEqual([]);
    await panel.getByRole('button',{name:'Measure query'}).click();
    await expect(panel).toContainText('Seq Scan → Index Scan');
    await expect(panel).toContainText('101.0×');
    await expect(panel.getByRole('cell',{name:'300',exact:true})).toBeVisible();
    await expectNoHorizontalOverflow(page);
    if (process.env.DB_EVIDENCE) await page.screenshot({path:process.env.DB_EVIDENCE+'/db-plan-'+scheme+'.png'});
    await page.keyboard.press('Escape');
    await expect(panel).toHaveCount(0);
    await pickMenuItem(page,menu,'Open transaction editor…');
    const tx=page.getByRole('dialog').filter({hasText:'PostgreSQL transaction'});
    await expect(tx).toBeVisible();
    expect(actions).toEqual(['measure']);
    await tx.getByRole('button',{name:'Begin transaction'}).click();
    for (const [i,statement] of updates.entries()) {
      await tx.locator('textarea').fill(statement);
      await tx.getByRole('button',{name:'Run in transaction'}).click();
      await expect(tx).toContainText('Executed statements ('+(i+1)+')');
    }
    await tx.locator('summary').click();
    await expect(tx).toContainText(updates[0]);
    if (process.env.DB_EVIDENCE) await page.screenshot({path:process.env.DB_EVIDENCE+'/db-tx-'+scheme+'.png'});
    await tx.getByRole('button',{name:'Roll back'}).click();
    await expect(tx).toContainText('Rolled back.');
    expect(actions).toEqual(['measure','begin','run','run','rollback']);
    expect(queries).toEqual([]);
    await expectNoHorizontalOverflow(page);
  });
}
