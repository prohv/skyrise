// Disposable CDP pages for operation contracts, not copies of vendor UIs.
// Each check observes the outcome separately from the driver's status.
const cases = {};
function add(id, url, command, html, check, rejected=false) {
  cases[id] = {url:'https://'+url, command, html, check, rejected};
}
function field(id,url,cmd,html,text) {
  add(id,url,cmd+' '+text,html,
    '(document.activeElement.value ?? document.activeElement.innerText) === '+JSON.stringify(text));
}
field('gemini','gemini.google.com/app','prepare gemini prompt',
  '<div contenteditable="true" role="textbox" aria-label="Enter a prompt for Gemini"></div>','Hello C++');
field('chatgpt','chatgpt.com/','prepare chatgpt prompt','<textarea placeholder="Chat with ChatGPT"></textarea>','Case & punctuation!');
field('deepseek','chat.deepseek.com/','prepare deepseek prompt','<textarea placeholder="Message DeepSeek"></textarea>','Explain Rust');
field('meet','meet.google.com/','prepare google meet code','<form><input aria-label="Enter meeting code"><button>Join</button></form>','abc-defg-hij');
for (const [name,host,aria] of [
  ['gmail','mail.google.com','Search mail'],['linkedin','www.linkedin.com','Search'],
  ['calendar','calendar.google.com','Search events'],['github','github.com','Search issues'],
  ['youtube music','music.youtube.com','Search songs, albums, artists, podcasts']]) {
  field(name+'Search',host+'/search','prepare '+name+' search','<input role="combobox" aria-label="'+aria+'">','Text & More');
}
add('githubFocus','github.com/demo/app/issues','focus github issue search',
  '<input placeholder="Search issues" value="is:issue is:open">',
  'document.activeElement.value==="is:issue is:open"');
add('google','www.google.com/search?q=rust','focus google result 2',
  '<a href="https://example.org/a"><h3>One</h3></a><a id="two" href="/goto?url=opaque"><h3>Two</h3></a>',
  'document.activeElement.id==="two"');
add('whatsapp','web.whatsapp.com/','open whatsapp chat with Alex',
  `<div id="side"><div data-tab="3" contenteditable="true" aria-label="Search"></div></div>
   <div id="pane-side"><div role="listitem"><span title="Alex" onclick="document.getElementById('main').hidden=false">Alex</span></div></div>
   <div id="main" hidden><header><span title="Alex">Alex</span></header>
   <footer><div contenteditable="true" role="textbox"></div></footer></div>`,
   '!document.querySelector("#main").hidden && !document.querySelector("footer div").innerText.trim()');
for (const [id,host,cmd,path] of [
  ['chatgptHistory','chatgpt.com','open chatgpt conversation Example','/c/example'],
  ['geminiHistory','gemini.google.com/app','open gemini conversation Example','/app/example'],
  ['deepseekHistory','chat.deepseek.com','open deepseek conversation Example','/a/chat/s/example'],
  ['issue','github.com/demo/app/issues','open github issue 42','/demo/app/issues/42'],
  ['pr','github.com/demo/app/pulls','open github pr 17','/demo/app/pull/17'],
  ['docs','docs.google.com','open google docs link Example','/document/fixture'],
  ['notion','app.notion.com','open notion link Example','/fixture'],
  ['vercel','vercel.com','open vercel link Example','/fixture'],
  ['render','dashboard.render.com','open render link Example','/fixture'],
  ['linkedin','www.linkedin.com','open linkedin link Example','/fixture']]) {
  add(id,host,cmd,'<a href="'+path+'">Example</a>', 'location.pathname==='+JSON.stringify(path));
}
for (const [name,host] of [['google docs','docs.google.com'],['gmail','mail.google.com'],['calendar','calendar.google.com'],['notion','app.notion.com'],['vercel','vercel.com'],['render','dashboard.render.com'],['linkedin','www.linkedin.com']]) {
  add(name+'Locate',host+'/locate','locate in '+name+' Planning',
    '<div style="height:2000px"></div><p>Planning</p>', 'scrollY>0 && document.querySelector("p").getAnimations().length===1');
}
// Local silent PCM buffer exercises Chromium's actual media seek implementation.
const pcm=Buffer.alloc(44+8000*4,128);
pcm.write('RIFF'); pcm.writeUInt32LE(pcm.length-8,4); pcm.write('WAVEfmt ',8);
pcm.writeUInt32LE(16,16); pcm.writeUInt16LE(1,20); pcm.writeUInt16LE(1,22);
pcm.writeUInt32LE(8000,24); pcm.writeUInt32LE(8000,28);
pcm.writeUInt16LE(1,32); pcm.writeUInt16LE(8,34); pcm.write('data',36); pcm.writeUInt32LE(pcm.length-44,40);
for(const [name,host] of [['youtube','www.youtube.com'],['youtube music','music.youtube.com']]){
  add(name+'Seek',host+'/watch?v=demo','seek '+name+' to 0:02',
    '<audio preload="auto" src="data:audio/wav;base64,'+pcm.toString('base64')+'"></audio>',
    'document.querySelector("audio").currentTime===2');
}
add('busy','chatgpt.com/existing','prepare chatgpt prompt Hello','<textarea id="prompt-textarea">Keep me</textarea>',
  'document.querySelector("textarea").value==="Keep me"',true);
add('duplicate','mail.google.com/duplicate','prepare gmail search Hello','<input type="search"><input type="search">',
  '[...document.querySelectorAll("input")].every(i=>!i.value)',true);
add('wrongRepo','github.com/demo/app/issues','open github issue 42','<a href="/elsewhere/app/issues/42">#42</a>',
  'location.pathname==="/demo/app/issues"',true);
add('login','chat.deepseek.com/sign_in','prepare deepseek prompt Hello','<input type="password"><input type="text">',
  '[...document.querySelectorAll("input")].every(i=>!i.value)',true);
add('wrongChat','chatgpt.com/other','open chatgpt conversation Example','<a href="/settings">Example</a>',
  'location.pathname==="/other"',true);
add('ambiguousText','calendar.google.com/duplicate','locate in calendar Planning','<p>Planning</p><p>Planning</p>',
  'document.getAnimations().length===0',true);
add('verification','meet.google.com/login','prepare google meet code abc-defg-hij','<input aria-label="Enter a code for verification">',
  'document.querySelector("input").value===""',true);
add('blocked','dashboard.render.com/reject','open render link Example','<a href="/delete">Example</a>',
  'location.pathname==="/reject"',true);
add('occupiedGemini','gemini.google.com/app','prepare gemini prompt Hello',
  '<div contenteditable="true" aria-label="Enter a prompt for Gemini">Keep</div>',
  "document.querySelector('div').innerText==='Keep'",true);
add('duplicateChat','chatgpt.com/','open chatgpt conversation Demo',
  '<a href="/c/one">Demo</a><a href="/c/two">Demo</a>',"location.pathname==='/'",true);
add('crossOriginNotion','app.notion.com/','open notion link Demo',
  '<a href="https://example.org/demo">Demo</a>',"location.hostname==='app.notion.com'",true);
add('canvasDocs','docs.google.com/document','locate in google docs Demo',
  '<canvas></canvas>',"scrollY===0",true);
add('disabledMeet','meet.google.com/','prepare google meet code abc-defg-hij',
  '<input disabled aria-label="Enter meeting code">',"document.querySelector('input').value===''",true);
add('hiddenGmail','mail.google.com/','prepare gmail search Test',
  '<input type="search" hidden>',"document.querySelector('input').value===''",true);
// Exercise the shared AX -> DOM -> trusted input path without a site adapter.
const choice = '<button id="choice" role="menuitemradio" aria-checked="false" ' +
  'onclick="this.setAttribute(&quot;aria-checked&quot;,&quot;true&quot;);window.clicks++">Compact view</button>';
for (const [id, extra] of [
  ['duplicateBelowFold', '<button style="position:absolute;top:2000px" role="menuitemradio" aria-checked="false">Compact view</button>'],
  ['coveredCenter', '<div style="position:fixed;left:80px;top:8px;width:50px;height:40px;background:red"></div>'],
  ['manyLinks', '<a href="/item">Unrelated</a>'.repeat(100)],
]) {
  add(id,'example.org/'+id,'select compact view',
    '<style>#choice{position:fixed;top:8px;left:8px;width:200px;height:40px}</style><script>window.clicks=0</script>' +
    (id==='coveredCenter' ? choice+extra : extra+choice),
    'window.clicks===1 && document.getElementById("choice").getAttribute("aria-checked")==="true"');
}
for (const [id, onfocus] of [
  ['focusRedirect', 'document.querySelector("textarea").focus()'],
  ['readonlyAfterFocus', 'this.readOnly=true'],
  ['secretAfterFocus', 'this.type="password"'],
]) {
  add(id,'mail.google.com/'+id,'prepare gmail search Test',
    `<input aria-label="Search mail" onfocus='${onfocus}'><textarea></textarea>`,
    '[...document.querySelectorAll("input,textarea")].every(el=>!el.value)',true);
  cases[id].status='page control unavailable or unsafe';
}
add('movingChoice','example.org/moving','select compact view',
  choice + `<script>window.clicks=0;let x=0;
    function move(){document.querySelector("button").style.transform="translateX("+(x+=2)+"px)";requestAnimationFrame(move)}
    move()</script>`, 'window.clicks===0', true);
cases.movingChoice.status='page control unavailable or unsafe';
module.exports=cases;
