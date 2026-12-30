const { chromium } = require('/node_modules/playwright')
const fs = require('node:fs')
async function exercise(){
  const url = 'https://127.0.0.1:48990'
  const cookie = fs.readFileSync(0,'utf8').trim()
  const i = cookie.indexOf('=')
  const browser = await chromium.launch({executablePath:'/usr/local/bin/test-browser',headless:true,args:['--ignore-certificate-errors','--disable-dev-shm-usage','--disable-gpu','--disable-breakpad']})
  const label = process.argv[2]
  try {
    const context = await browser.newContext({ignoreHTTPSErrors:true,viewport:{width:1400,height:1100}})
    await context.addCookies([{name:cookie.slice(0,i),value:cookie.slice(i+1),url}])
    const page = await context.newPage()
    page.setDefaultTimeout(6800)
    const errors = []
    page.on('pageerror',e=>errors.push(e.message.slice(0,120)))
    if (label === 'stage' || label === 'revert') {
      const changes = []
      page.on('response', res => {
        const req = res.request()
        if (req.method() === 'POST' && new URL(req.url()).pathname === '/api/core-updates') {
          changes.push({...req.postDataJSON(), status:res.status()})
        }
      })
      await page.goto(url+'/plugins')
      const key = 'host.pairing-policy'
      const panel = page.locator('.core-updates')
      const line = panel.locator('li').filter({has:page.getByText(key,{exact:true})})
      const button = (action) => line.getByRole('button',{name:action+' '+key,exact:true})
      if (label === 'stage') {
        await button('Check').click()
        await button('Update').click()
        await button('Roll back').waitFor()
      } else {
        await button('Roll back').click()
        await page.locator('dialog[open]').getByRole('button',{name:'Roll back',exact:true}).click()
        await button('Roll back').waitFor({state:'hidden'})
        await panel.getByText('Restart the service to load the selected modules.', {exact:true}).waitFor()
      }
      await line.scrollIntoViewIfNeeded()
      if(fs.existsSync('/proof'))await page.screenshot({path:'/proof/'+label+'.png'})
      process.stdout.write(JSON.stringify({label,version:browser.version(),changes,errors,line:await line.innerText()}))
      return
    }
    await page.goto(url+'/settings?category=network#setting-pairing_max_pending')
    const field = page.locator('#setting-pairing_max_pending')
    await field.waitFor({state:'visible',timeout:3000}).catch(()=>{})
    const info = {label,version:browser.version(),path:new URL(page.url()).pathname,errors,
                  notice:await page.evaluate(()=>document.querySelector('#release-notice')?.textContent ?? null),
                  field:await field.isVisible(),named:await page.getByText('Pending pairing requests',{exact:true}).first().isVisible()}
    if(info.field){
      info.before = await field.inputValue()
      await field.fill('3')
      await field.press('Tab')
      const submit = page.locator('button[type="submit"]')
      info.can_submit = await submit.isEnabled()
      if(info.can_submit){
        const pending = page.waitForResponse(r => new URL(r.url()).pathname==='/api/config' && ['POST','PATCH','PUT'].includes(r.request().method()))
        await submit.click()
        const response = await pending
        const req = response.request()
        info.write={method:req.method(),value:req.postDataJSON().pairing_max_pending,status:response.status()}
        await page.waitForTimeout(250)
      }
      if(fs.existsSync('/proof'))await page.screenshot({path:'/proof/'+label+'.png'})
      await page.reload()
      await field.waitFor({state:'visible'})
      info.reload = await field.inputValue()
    }else{
      info.timeout_visible = await page.locator('#setting-pairing_timeout_seconds').isVisible()
      if(fs.existsSync('/proof'))await page.screenshot({path:'/proof/'+label+'.png'})
    }
    process.stdout.write(JSON.stringify(info))
  } finally { await browser.close() }
}
exercise().catch(e=>{ console.error(e); process.exitCode=1 })
