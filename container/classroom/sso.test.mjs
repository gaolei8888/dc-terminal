import test from 'node:test';import assert from 'node:assert/strict';import fs from 'node:fs';import os from 'node:os';import path from 'node:path';import http from 'node:http';
import {Store} from './store.mjs';import {Classroom} from './server.mjs';
test('school identity login binds browser, consumes once and enforces live teacher roster',async()=>{
 const dir=fs.mkdtempSync(path.join(os.tmpdir(),'dcw-sso-'));let denied=false,fail=false,role='teacher';const teacherStudents=[{tenant:'school-a',subject:'1',name:'同名',classId:'10',className:'一班'}];
 const issuer=http.createServer(async(req,res)=>{let raw='';for await(const chunk of req)raw+=chunk;if(fail){res.writeHead(503);return res.end();}const q=JSON.parse(raw);assert.ok(['Bearer student-key','Bearer teacher-key'].includes(req.headers.authorization));res.setHeader('Content-Type','application/json');res.end(JSON.stringify({active:!denied,role:req.url==='/student'?'student':role,students:teacherStudents}));});await new Promise(r=>issuer.listen(0,'127.0.0.1',r));const endpoint='http://127.0.0.1:'+issuer.address().port;
 const store=new Store(dir,{password:'local-password'}),driver={maxRunning:2,status:async()=>({status:'new'}),rpc:async()=>({Sessions:[]})};
 const app=new Classroom({store,driver,secure:false,origin:'http://127.0.0.1',issuers:{classroom:{key:'student-key',launchUrl:endpoint+'/launch',permissionsUrl:endpoint+'/student'},classeditor:{key:'teacher-key',launchUrl:endpoint+'/launch',permissionsUrl:endpoint+'/teacher'}},ssoAllowHttp:true});await new Promise(r=>app.server.listen(0,'127.0.0.1',r));const base='http://127.0.0.1:'+app.server.address().port;app.origin=base;
 const get=(p,cookie)=>fetch(base+p,{headers:cookie?{Cookie:cookie}:{},redirect:'manual'});const post=(p,data,headers={})=>fetch(base+p,{method:'POST',headers:{'Content-Type':'application/json',...headers},body:JSON.stringify(data),redirect:'manual'});
 async function start(issuer='classroom'){const r=await get('/sso/start?issuer='+issuer);assert.equal(r.status,302);return {state:new URL(r.headers.get('location')).searchParams.get('state'),cookie:r.headers.get('set-cookie').split(';')[0]};}
 async function mint(challenge,tenant='school-a',subject='1',issuer='classroom'){const r=await post('/integration/tickets',{tenant,subject,name:'同名',state:challenge.state},{Authorization:'Bearer '+(issuer==='classroom'?'student-key':'teacher-key'),'X-DCT-Issuer':issuer});assert.equal(r.status,200,await r.clone().text());const url=(await r.json()).url;assert.equal(new URL(url).pathname,'/sso/');return new URLSearchParams(new URL(url).hash.slice(1)).get('ticket');}
 try{
  const ch=await start();const token=await mint(ch);
  assert.equal((await post('/sso/consume',{ticket:token},{Cookie:'dcw_sso_state='+'a'.repeat(64),Origin:base})).status,401,'wrong browser rejected');
  const redeemed=await post('/sso/consume',{ticket:token},{Cookie:ch.cookie,Origin:base});assert.equal(redeemed.status,200);const url=(await redeemed.json()).url;assert.match(url,/^\/w\/[a-f0-9]{32}\/$/);assert.ok(!url.includes('#t='));const studentCookie=redeemed.headers.get('set-cookie').split(';')[0];
  assert.equal((await post('/sso/consume',{ticket:token},{Cookie:ch.cookie,Origin:base})).status,401,'ticket single use');assert.equal((await get('/admin/api/state',studentCookie)).status,401);
  const again=await start();const repeat=await post('/sso/consume',{ticket:await mint(again)},{Cookie:again.cookie,Origin:base});assert.equal((await repeat.json()).url,url,'stable identity reopens own workspace');
  const other=await start();const r2=await post('/sso/consume',{ticket:await mint(other,'school-b')},{Cookie:other.cookie,Origin:base});assert.notEqual((await r2.json()).url,url,'same user ID in another tenant stays isolated');
  const teacher=await start('classeditor');const rt=await post('/sso/consume',{ticket:await mint(teacher,'school-a','2','classeditor')},{Cookie:teacher.cookie,Origin:base});assert.equal(rt.status,200);const tc=rt.headers.get('set-cookie').split(';')[0];const state=await(await get('/admin/api/state',tc)).json();assert.equal(state.students.length,1);assert.equal(state.permissions.manageAccess,false);const own=state.students[0].id,foreign=store.data.students.find(w=>w.externalIdentity.tenant==='school-b').id;
  assert.equal((await get('/admin/api/students/'+foreign+'/observe',tc)).status,403);assert.equal((await get('/admin/api/students/'+own+'/observe',tc)).status,200);
  assert.equal((await post('/admin/api/students/'+own+'/link',{}, {Cookie:tc})).status,403);assert.equal((await post('/admin/api/students',{names:['fake']},{Cookie:tc})).status,403);
  app.sso.cache.clear();teacherStudents.splice(0);assert.equal((await get('/admin/api/students/'+own+'/observe',tc)).status,403,'roster revocation applies');
  app.sso.cache.clear();fail=true;assert.equal((await get('/admin/api/state',tc)).status,503,'issuer outage fails closed');fail=false;
  assert.equal((await post('/integration/tickets',{},{Authorization:'Bearer wrong','X-DCT-Issuer':'classeditor'})).status,401);
  const expiry=await start();const expired=await mint(expiry);store.data.ssoTickets.find(t=>t.key).expires=0;assert.equal((await post('/sso/consume',{ticket:expired},{Cookie:expiry.cookie,Origin:base})).status,401);
  assert.equal((await get('/sso/start?issuer=unknown')).status,400);
 }finally{await app.close();await new Promise(r=>issuer.close(r));fs.rmSync(dir,{recursive:true,force:true});}
});
test('tablet activation: service-side device ticket, single-use claim gives a 180 day device session', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'dcw-devticket-'));
  let active = true, role = 'student', fail = false;
  const issuer = http.createServer(async (req, res) => {
    for await (const _ of req);
    if (fail) { res.writeHead(503); return res.end(); }
    res.setHeader('Content-Type', 'application/json');
    res.end(JSON.stringify({active, role, students: []}));
  });
  await new Promise(r => issuer.listen(0, '127.0.0.1', r));
  const endpoint = 'http://127.0.0.1:' + issuer.address().port;
  const store = new Store(dir, {password: 'local-password'});
  const driver = {maxRunning: 2, status: async () => ({status: 'running'}), rpc: async () => ({Sessions: []})};
  const app = new Classroom({store, driver, secure: false, origin: 'http://127.0.0.1', issuers: {
    classroom: {key: 'student-key', launchUrl: endpoint + '/launch', permissionsUrl: endpoint + '/student'},
    classeditor: {key: 'teacher-key', launchUrl: endpoint + '/launch', permissionsUrl: endpoint + '/teacher'},
  }, ssoAllowHttp: true});
  await new Promise(r => app.server.listen(0, '127.0.0.1', r));
  const base = 'http://127.0.0.1:' + app.server.address().port; app.origin = base;
  const post = (p, data, headers = {}) => fetch(base + p, {method: 'POST', headers: {'Content-Type': 'application/json', ...headers}, body: JSON.stringify(data)});
  const service = {Authorization: 'Bearer student-key', 'X-DCT-Issuer': 'classroom'};
  const person = {tenant: 'senior', subject: '13800000000', name: '王阿姨', deviceId: 'tab-01', deviceLabel: '客厅平板'};
  const mint = async (extra = {}) => { const r = await post('/integration/device-tickets', {...person, ...extra}, service); assert.equal(r.status, 200, await r.clone().text()); return (await r.json()).workspace; };
  const claim = (id, ticket, extra = {}) => post(`/w/${id}/_device/claim`, {ticket, client: 'dc-android'}, extra);
  const DAY = 86400000;
  try {
    // 1. mint: shape, 60 s, no session handed to classroom
    const ws = await mint();
    assert.match(ws.id, /^[a-f0-9]{32}$/); assert.match(ws.ticket, /^[a-f0-9]{64}$/);
    assert.ok(Math.abs(ws.expiresAt - (Date.now() + 60000)) < 5000);
    assert.deepEqual(Object.keys(ws).sort(), ['expiresAt', 'id', 'ticket']);
    assert.ok(!JSON.stringify(store.data.deviceTickets).includes(ws.ticket), 'only the digest is stored');
    // stable identity → same workspace
    const again = await mint({deviceId: 'tab-02'});
    assert.equal(again.id, ws.id);

    // 2. claim: cookie, device session, deviceId kept
    const r = await claim(ws.id, ws.ticket);
    assert.equal(r.status, 200, await r.clone().text());
    const sc = r.headers.get('set-cookie'), body = await r.json();
    assert.match(sc, /^dcw_student=[a-f0-9]{64}/); assert.match(sc, /Max-Age=15552000/); assert.match(sc, new RegExp(`Path=/w/${ws.id}/`)); assert.match(sc, /HttpOnly/); assert.match(sc, /SameSite=Strict/);
    assert.equal(body.ok, true); assert.ok(Math.abs(body.expiresAt - (Date.now() + 180 * DAY)) < 5000);
    assert.ok(!JSON.stringify(body).includes(sc.split(';')[0].slice(12)));
    const s = [...app.sessions.values()].find(x => x.deviceId === 'tab-01');
    assert.equal(s.device, true); assert.equal(s.deviceLabel, '客厅平板'); assert.equal(s.student, ws.id); assert.equal(s.external.subject, '13800000000');
    assert.ok(store.data.sessions.some(x => x.key === s.key), 'persisted');
    const cookie = sc.split(';')[0];
    assert.equal((await fetch(`${base}/w/${ws.id}/_dct/presence`, {headers: {Cookie: cookie}})).status, 200);
    // existing renewal endpoint works with it
    assert.equal((await post(`/w/${ws.id}/_device/session`, {client: 'dc-android'}, {Cookie: cookie})).status, 200);

    // 3. single use; wrong workspace; expired; rotated; bad client; foreign origin
    assert.equal((await claim(ws.id, ws.ticket)).status, 401, 'single use');
    const other = await mint({tenant: 'other', subject: '1'});
    assert.equal((await claim(ws.id, other.ticket)).status, 401, 'ticket bound to its workspace');
    assert.equal((await claim(other.id, other.ticket)).status, 401, 'a wrong-workspace attempt burns the ticket');
    const expired = await mint(); store.data.deviceTickets.find(t => t.deviceId === 'tab-01').expires = Date.now() - 1;
    assert.equal((await claim(ws.id, expired.ticket)).status, 401, 'expired');
    const rotated = await mint(); store.student(ws.id).generation++;
    assert.equal((await claim(ws.id, rotated.ticket)).status, 401, 'workspace link reset after minting');
    assert.equal((await fetch(`${base}/w/${ws.id}/_dct/presence`, {headers: {Cookie: cookie}})).status, 401, 'reset also drops the old device');
    const fresh = await mint();
    assert.equal((await claim(ws.id, fresh.ticket, {Origin: 'https://evil.example'})).status, 403);
    assert.equal((await post(`/w/${ws.id}/_device/claim`, {ticket: fresh.ticket, client: 'web'})).status, 400);
    assert.equal((await claim(ws.id, 'zz')).status, 401);
    assert.equal((await claim(ws.id, fresh.ticket)).status, 200, 'rejected attempts above did not burn it');

    // 4. permissions checked on claim too
    const late = await mint(); active = false; app.sso.cache.clear();
    assert.equal((await claim(ws.id, late.ticket)).status, 401);
    active = true; app.sso.cache.clear();
    store.student(ws.id).disabled = true;
    assert.equal((await post('/integration/device-tickets', person, service)).status, 403, 'disabled workspace cannot be activated');
    store.student(ws.id).disabled = false;

    // 5. mint rejects
    assert.equal((await post('/integration/device-tickets', person, {...service, Authorization: 'Bearer wrong'})).status, 401);
    assert.equal((await post('/integration/device-tickets', person, {Authorization: 'Bearer teacher-key', 'X-DCT-Issuer': 'classeditor'})).status, 401, 'teacher issuer cannot mint device tickets');
    assert.equal((await post('/integration/device-tickets', {...person, state: undefined})).status, 401, 'no service key');
    for (const bad of [{deviceId: ''}, {deviceId: 'a b'}, {deviceId: 'x'.repeat(129)}, {deviceLabel: 'x'.repeat(81)}, {deviceLabel: 'a\nb'}, {name: ''}, {subject: 'abc'}])
      assert.equal((await post('/integration/device-tickets', {...person, ...bad}, service)).status, 400, JSON.stringify(bad));
    const noLabel = {...person}; delete noLabel.deviceLabel;
    assert.equal((await post('/integration/device-tickets', noLabel, service)).status, 200, 'label optional');
    role = 'teacher'; app.sso.cache.clear();
    assert.equal((await post('/integration/device-tickets', person, service)).status, 403);
    role = 'student'; fail = true; app.sso.cache.clear();
    assert.equal((await post('/integration/device-tickets', person, service)).status, 503, 'issuer outage fails closed');
    fail = false;
  } finally { await app.close(); await new Promise(r => issuer.close(r)); fs.rmSync(dir, {recursive: true, force: true}); }
});
