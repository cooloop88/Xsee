// 把 20 版展开成纯静态 HTML 片段（present_visualization 会剥掉 <script>，所以必须预生成）
const fs = require('fs');
const OUT = 'C:/Users/lz/.qoder-cn/app/chat-session-visualizations/2c868205-2f39-416b-8376-b765d81bd651/visualizations/xsee20.html';

const CSS = `
.xroot{background:#04060a;color:#c7cfd8;font-family:"Segoe UI","Microsoft YaHei UI",sans-serif;padding:22px 24px 60px}
.xroot h1{font-family:Bahnschrift,"Segoe UI Semibold",sans-serif;font-size:22px;color:#fff;margin:0 0 8px;letter-spacing:.3px}
.xroot .lead{font-size:12.5px;line-height:1.85;color:#7f8b98;max-width:1300px;margin:0 0 22px}
.xroot .lead b{color:#dbe3ea}
.xroot .vwrap{margin:0 0 26px;border:1px solid #161b22;border-radius:14px;padding:12px;background:#070a0e}
.xroot .vh{display:flex;align-items:baseline;gap:10px;margin:0 0 10px;flex-wrap:wrap}
.xroot .vh .no{font-family:Bahnschrift,sans-serif;font-size:12px;font-weight:700;color:#04060a;background:#8b98a6;border-radius:6px;padding:3px 9px}
.xroot .vh .nm{font-family:Bahnschrift,sans-serif;font-size:17px;color:#fff;font-weight:700;letter-spacing:.3px}
.xroot .vh .ds{font-size:11.5px;color:#7f8b98;font-family:Consolas,monospace}
.xroot .why{font-size:12px;line-height:1.75;color:#8592a0;margin:0 0 10px;max-width:1300px}
.xroot .why code{font-family:Consolas,monospace;font-size:11px;color:#c8f050}
.xroot .frame{width:760px;height:428px;overflow:hidden;border-radius:10px;background:#000;position:relative;margin:0 auto}
.xroot .frame>*{transform-origin:0 0;transform:scale(.506)}
.xroot .win{width:1500px;height:846px;position:relative;overflow:hidden;font-size:12px;background:var(--bg);color:var(--t2)}
.xroot .wall{position:absolute;inset:0;overflow:hidden;padding:var(--wallPad);display:grid;
  grid-template-columns:repeat(auto-fill,minmax(var(--cellW),1fr));gap:var(--gap);align-content:start}
.xroot .wall .fog{position:absolute;inset:0;pointer-events:none;
  background:radial-gradient(900px 520px at 30% 0%,var(--fog1),transparent 70%),radial-gradient(700px 460px at 88% 92%,var(--fog2),transparent 72%)}
.xroot .wall.noFog .fog{display:none}
.xroot .ti{position:relative;height:var(--cardH);border-radius:var(--radc);overflow:hidden;background:var(--cardbg);
  box-shadow:var(--cardSh);border:var(--cardBw) solid var(--cardEdge)}
.xroot .ti .im{height:calc(var(--cardH) - 40px);width:100%;display:block}
.xroot .ti .cap2{position:absolute;left:0;right:0;bottom:0;height:40px;display:flex;align-items:center;gap:7px;padding:0 10px;
  background:linear-gradient(transparent,var(--capBg))}
.xroot .ti .cap2 b{font-size:var(--fCard);font-weight:600;color:var(--t1);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.xroot .ti .cap2 s{margin-left:auto;text-decoration:none;font-family:Consolas,monospace;font-size:calc(var(--fCard) - 1px);color:var(--t3)}
.xroot .ti.sel{box-shadow:var(--cardShSel);border-color:var(--selEdge)}
.xroot .pane{background:var(--pane);border:var(--paneBw) solid var(--edge);box-shadow:var(--paneSh);border-radius:var(--rad);
  backdrop-filter:blur(var(--blur)) saturate(var(--sat));-webkit-backdrop-filter:blur(var(--blur)) saturate(var(--sat))}
.xroot .pill{position:absolute;height:var(--barH);display:flex;align-items:center;gap:10px;padding:0 10px 0 14px;border-radius:var(--radPill)}
.xroot .pill.top{left:var(--topL);top:var(--inset);width:var(--topW)}
.xroot .pill.wb{right:var(--inset);top:var(--inset);width:var(--wbW);gap:2px;justify-content:flex-end;padding:0 6px}
.xroot .fullbar{position:absolute;left:0;right:0;top:0;height:var(--barH);display:flex;align-items:center;gap:12px;padding:0 16px 0 120px;
  background:var(--pane);border-bottom:var(--paneBw) solid var(--edge);backdrop-filter:blur(var(--blur)) saturate(var(--sat))}
.xroot .bc{display:flex;align-items:center;gap:7px;font-size:var(--fCrumb);color:var(--t2);white-space:nowrap;
  font-family:Bahnschrift,"Segoe UI Semibold",sans-serif;letter-spacing:.2px}
.xroot .bc b{color:var(--t1);font-weight:700}
.xroot .bc i{color:var(--t3);font-style:normal}
.xroot .sarc{margin-left:auto;display:flex;align-items:center;gap:7px;height:26px;min-width:180px;padding:0 10px;border-radius:var(--radPill);
  background:var(--ctlBg);border:var(--paneBw) solid var(--ctlEdge);color:var(--t3);font-size:11px}
.xroot .sarc input{background:none;border:0;color:var(--t1);font-family:Consolas,monospace;font-size:11px;width:70px}
.xroot .seg{display:flex;gap:2px;padding:3px;border-radius:var(--radPill);background:var(--ctlBg)}
.xroot .seg u{width:24px;height:19px;border-radius:var(--radPill);display:flex;align-items:center;justify-content:center;color:var(--t3);text-decoration:none;font-size:11px}
.xroot .seg u.on{background:var(--segOn);color:var(--t1)}
.xroot .zl{display:flex;align-items:center;gap:5px;color:var(--t3);font-family:Consolas,monospace;font-size:10px}
.xroot .zl .tk{width:42px;height:3px;border-radius:2px;background:var(--ctlBg);position:relative}
.xroot .zl .tk i{position:absolute;inset:0 58% 0 0;background:var(--acc);border-radius:2px}
.xroot .wbtns{display:flex;gap:2px}
.xroot .wbtns u{width:28px;height:28px;border-radius:var(--radPill);display:flex;align-items:center;justify-content:center;color:var(--t3);text-decoration:none;font-size:12px}
.xroot .wbtns .sep{width:1px;height:20px;background:var(--edge);align-self:center;margin:0 3px}
.xroot .rail{position:absolute;left:var(--inset);top:var(--railT);bottom:var(--inset);width:var(--railW);padding:10px 0;
  display:flex;flex-direction:column;align-items:center;gap:var(--railGap);border-radius:var(--rad)}
.xroot .rk{width:var(--rkS);height:var(--rkS);border-radius:var(--radRk);display:flex;align-items:center;justify-content:center;
  color:var(--t2);font-size:13px;flex:none;background:var(--rkBg)}
.xroot .rk.on{background:var(--accSoft);color:var(--acc);font-weight:700}
.xroot .rk.end{margin-top:auto}
.xroot .dock{position:absolute;left:50%;transform:translateX(-50%);bottom:var(--inset);height:var(--barH);display:flex;align-items:center;gap:3px;
  padding:0 9px;border-radius:var(--rad)}
.xroot .dock.full{left:var(--inset);right:var(--inset);transform:none;justify-content:center}
.xroot .dk{height:var(--dkH);min-width:var(--dkH);border-radius:var(--radRk);display:flex;align-items:center;justify-content:center;
  color:var(--t2);font-size:13px;padding:0 9px}
.xroot .dsep{width:var(--paneBw);height:22px;background:var(--edge);margin:0 4px}
.xroot .dstat{font-family:Consolas,monospace;font-size:10.5px;color:var(--t3);padding-left:10px;margin-left:4px;
  border-left:var(--paneBw) solid var(--edge);white-space:nowrap}
.xroot .dstat b{color:var(--t1);font-weight:400}
.xroot .insp{position:absolute;right:var(--inset);top:var(--railT);bottom:var(--inset);width:var(--inspW);padding:var(--inspPad);
  display:flex;flex-direction:column;gap:9px;border-radius:var(--rad)}
.xroot .ipt{display:flex;gap:3px;padding:3px;border-radius:var(--radTab);background:var(--ctlBg)}
.xroot .ipt u{flex:1;text-align:center;padding:5px 0;border-radius:var(--radTabI);font-size:11px;color:var(--t3);text-decoration:none}
.xroot .ipt u.on{background:var(--segOn);color:var(--t1)}
.xroot .ihd{display:flex;align-items:center;gap:8px}
.xroot .ihd b{font-size:13px;font-weight:700;color:var(--t1);font-family:Bahnschrift,sans-serif;letter-spacing:.3px}
.xroot .ihd s{margin-left:auto;text-decoration:none;font-family:Consolas,monospace;font-size:10px;color:var(--t3)}
.xroot .isecl{font-family:Bahnschrift,sans-serif;font-size:10px;letter-spacing:1.2px;color:var(--t3);font-weight:600;margin-top:4px}
.xroot .ifmt{display:grid;grid-template-columns:repeat(4,1fr);gap:5px}
.xroot .ifmt u{height:28px;border-radius:var(--radTabI);display:flex;align-items:center;justify-content:center;font-family:Consolas,monospace;
  font-size:10.5px;letter-spacing:.3px;color:var(--t3);background:var(--ctlBg);border:var(--paneBw) solid var(--ctlEdge);text-decoration:none}
.xroot .ifmt u.on{background:var(--acc);border-color:var(--acc);color:var(--accInk);font-weight:700}
.xroot .irow{display:flex;align-items:center;gap:8px;font-size:11px;color:var(--t3)}
.xroot .irow>span:first-child{width:42px;flex:none}
.xroot .isl{flex:1;height:3px;border-radius:2px;background:var(--ctlBg);position:relative}
.xroot .isl u{position:absolute;left:0;top:0;bottom:0;background:var(--acc);border-radius:2px}
.xroot .isl b{position:absolute;top:-4px;width:11px;height:11px;margin-left:-5px;border-radius:50%;background:var(--t1);box-shadow:0 2px 6px rgba(0,0,0,.6)}
.xroot .ivv{width:32px;text-align:right;font-family:Consolas,monospace;font-size:10px;color:var(--t1)}
.xroot .iin{flex:1;min-width:0;height:26px;border-radius:var(--radTabI);border:var(--paneBw) solid var(--ctlEdge);background:var(--ctlBg);
  color:var(--t1);font-family:Consolas,monospace;font-size:10.5px;padding:0 8px;line-height:26px}
.xroot .ick{display:flex;align-items:center;gap:7px;font-size:11px;color:var(--t2)}
.xroot .ick i{width:13px;height:13px;border-radius:var(--radChk);border:1px solid var(--ctlEdge);display:flex;align-items:center;justify-content:center;
  font-size:8px;font-style:normal;color:var(--accInk)}
.xroot .ick i.on{background:var(--acc);border-color:var(--acc)}
.xroot .igo{margin-top:auto;height:34px;border:0;border-radius:var(--radBtn);background:var(--acc);color:var(--accInk);
  font-family:Bahnschrift,sans-serif;font-size:12.5px;font-weight:700;letter-spacing:.5px;line-height:34px;text-align:center}
.xroot .iprog{display:flex;align-items:center;gap:8px;font-family:Consolas,monospace;font-size:10px;color:var(--t3)}
.xroot .iprog .b{flex:1;height:4px;border-radius:2px;background:var(--ctlBg);overflow:hidden}
.xroot .iprog .b i{display:block;height:100%;width:62%;background:var(--acc)}
.xroot .menu{position:absolute;left:520px;top:250px;min-width:170px;padding:4px 3px;display:flex;flex-direction:column;gap:1px;
  border-radius:var(--radMenu);background:var(--pane);border:var(--paneBw) solid var(--edge);box-shadow:var(--menuSh);
  backdrop-filter:blur(var(--blur)) saturate(var(--sat))}
.xroot .mi{height:26px;display:flex;align-items:center;padding:0 11px;border-radius:var(--radTabI);font-size:11.5px;color:var(--t2)}
.xroot .mi s{margin-left:auto;text-decoration:none;font-family:Consolas,monospace;font-size:9.5px;color:var(--t3)}
.xroot .msp{height:var(--paneBw);background:var(--edge);margin:3px 7px}
`;

const D = { bg:'#0b0d10', pane:'rgba(20,24,30,.62)', line:'#1c232d', edge:'rgba(255,255,255,.12)', t1:'#eef0f2', t2:'#ccd4dd',
  t3:'#8d9aa8', acc:'#c8f050', accInk:'#0d1014', accSoft:'rgba(200,240,80,.16)', ctlBg:'rgba(255,255,255,.07)',
  ctlEdge:'rgba(255,255,255,.10)', segOn:'rgba(255,255,255,.14)', cardbg:'#15181d', capBg:'rgba(6,8,10,.9)',
  fog1:'#141821', fog2:'#10151c' };
const L = { bg:'#f2f3f5', pane:'rgba(255,255,255,.78)', line:'#dcdfe4', edge:'rgba(20,26,34,.12)', t1:'#171b21', t2:'#454e59',
  t3:'#8b939d', acc:'#2f7d32', accInk:'#ffffff', accSoft:'rgba(47,125,50,.14)', ctlBg:'rgba(20,26,34,.05)',
  ctlEdge:'rgba(20,26,34,.12)', segOn:'rgba(20,26,34,.10)', cardbg:'#ffffff', capBg:'rgba(255,255,255,.92)',
  fog1:'#e8ebef', fog2:'#e3e7ec' };

const W = [
 {n:'现状对照',d:'大圆角 + 强磨砂 + 无纱',why:'你现在的样子，当基准用。圆角<code>20/10</code>、磨砂<code>26px</code>、纱<code>α .62</code>、发丝边<code>白 12%</code>、无阴影。',v:{}},
 {n:'素白',d:'浅色 · 直角 · 无磨砂',pal:L,v:{rad:'0px',radc:'0px',radPill:'0px',radRk:'0px',radTab:'0px',radTabI:'0px',radChk:'0px',radBtn:'0px',radMenu:'0px',
  blur:'0px',sat:'100%',pane:'rgba(255,255,255,.985)',paneBw:'1px',edge:'rgba(20,26,34,.16)',paneSh:'none',menuSh:'none',
  cardSh:'0 0 0 1px rgba(20,26,34,.12)',cardShSel:'0 0 0 2px #2f7d32',fog:'none',gap:'10px',barH:'40px'},
  why:'浅色版：整界面白底、<b>直角</b>、不磨砂，区块全靠 <code>1px</code> 深灰线切。'},
 {n:'米灰',d:'浅色 · 6 圆角 · 柔影',pal:L,v:{rad:'6px',radc:'5px',radPill:'6px',radRk:'5px',radTab:'6px',radTabI:'4px',radChk:'2px',radBtn:'6px',radMenu:'6px',
  blur:'0px',pane:'rgba(255,255,255,.97)',paneBw:'1px',edge:'rgba(20,26,34,.1)',paneSh:'0 4px 14px -6px rgba(20,26,34,.22)',
  cardSh:'0 1px 4px -1px rgba(20,26,34,.14)',cardShSel:'0 0 0 2px #2f7d32',menuSh:'0 10px 30px -10px rgba(20,26,34,.3)',fog:'none',gap:'12px'},
  why:'浅色里最保守的一版：<code>6px</code> 圆角 + 一层柔影，白底但不刺眼，边界靠影不靠线。'},
 {n:'宣纸',d:'浅色暖 · 无框 · 大留白',pal:L,v:{bg:'#f5f2ec',pane:'rgba(255,253,248,.96)',cardbg:'#fffdf8',t1:'#1d1b17',t2:'#4c4740',t3:'#948d82',
  line:'#e2ddd2',edge:'transparent',ctlBg:'rgba(29,27,23,.05)',ctlEdge:'transparent',segOn:'rgba(29,27,23,.09)',acc:'#b4530f',accInk:'#fff',
  accSoft:'rgba(180,83,15,.12)',capBg:'rgba(255,253,248,.92)',fog1:'transparent',fog2:'transparent',
  rad:'14px',radc:'12px',radPill:'14px',radRk:'11px',radTab:'12px',radTabI:'9px',radBtn:'12px',radMenu:'12px',paneBw:'0px',cardBw:'0px',
  blur:'0px',paneSh:'0 10px 30px -18px rgba(60,45,20,.4)',cardSh:'0 2px 10px -6px rgba(60,45,20,.35)',cardShSel:'0 0 0 2px #b4530f',
  menuSh:'0 16px 40px -18px rgba(60,45,20,.4)',gap:'20px',inspPad:'18px',wallPad:'70px 26px 116px 88px'},
  why:'暖白底 + <b>零边框</b>：不画一条线，只靠纸色差和影分区块，格子留白最大。强调色换成赭橙。'},
 {n:'石墨',d:'深中性 · 直角 · 明度台阶',v:{bg:'#141517',pane:'#212327',cardbg:'#1b1d20',edge:'#2e3136',line:'#2e3136',t3:'#6d7278',
  ctlBg:'#26282c',ctlEdge:'#33363b',segOn:'#3a3e44',acc:'#d4d9df',accInk:'#141517',accSoft:'#2f3338',fog1:'#1c1f23',fog2:'#171a1d',
  capBg:'rgba(10,11,13,.9)',rad:'0px',radc:'0px',radPill:'0px',radRk:'0px',radTab:'0px',radTabI:'0px',radChk:'0px',radBtn:'0px',radMenu:'0px',
  blur:'0px',paneBw:'1px',paneSh:'none',cardSh:'0 0 0 1px #2e3136',cardShSel:'0 0 0 2px #d4d9df',menuSh:'none',gap:'8px',barH:'38px'},
  why:'深色但<b>不磨砂、无影</b>：三层明度台阶硬切——墙 <code>#141517</code> → 面板 <code>#212327</code> → 卡片 <code>#1b1d20</code>，全是直角。'},
 {n:'砚青',d:'深带青 · 小圆角 · 细边',v:{bg:'#0a1014',pane:'rgba(18,28,34,.8)',cardbg:'#101a20',edge:'rgba(120,200,220,.16)',line:'#16242c',
  t1:'#e4f0f4',t2:'#a9c4ce',t3:'#5f7d88',acc:'#4ad6e0',accInk:'#04121a',accSoft:'rgba(74,214,224,.14)',ctlBg:'rgba(120,200,220,.08)',
  ctlEdge:'rgba(120,200,220,.14)',segOn:'rgba(120,200,220,.16)',fog1:'#12242c',fog2:'#0d1c22',capBg:'rgba(4,12,16,.9)',
  rad:'8px',radc:'6px',radPill:'999px',radRk:'7px',radTab:'8px',radTabI:'6px',radChk:'3px',radBtn:'8px',radMenu:'8px',
  blur:'22px',sat:'175%',paneBw:'1px',cardBw:'1px',paneSh:'0 12px 28px -14px rgba(0,0,0,.8)',cardSh:'0 0 0 1px rgba(120,200,220,.1)',
  cardShSel:'0 0 0 2px #4ad6e0',menuSh:'0 20px 44px -20px rgba(0,0,0,.9)',gap:'12px'},
  why:'唯一一版整界面带青底：墙、卡片、边线、强调色同一支青，色相不混。'},
 {n:'墨玉',d:'深 · 大圆角 · 强磨砂重纱',v:{bg:'#08090c',pane:'rgba(22,26,34,.86)',cardbg:'#141821',edge:'rgba(255,255,255,.1)',
  blur:'44px',sat:'190%',paneBw:'1px',rad:'28px',radc:'20px',radPill:'999px',radRk:'18px',radTab:'16px',radTabI:'12px',radChk:'6px',radBtn:'18px',radMenu:'20px',
  paneSh:'0 30px 70px -30px rgba(0,0,0,.95)',cardSh:'0 10px 26px -16px rgba(0,0,0,.9)',cardShSel:'0 0 0 2px #c8f050,0 26px 46px -18px rgba(0,0,0,.95)',
  menuSh:'0 30px 60px -24px rgba(0,0,0,.95)',gap:'16px',barH:'48px',dkH:'40px',rkS:'44px'},
  why:'和你现在最像，只是把磨砂拉到 <code>44px</code>、圆角 <code>28</code>、纱 <code>α .86</code>、四栏都加厚——等于"现状加强档"。'},
 {n:'玄黑',d:'纯黑 · 高对比 · 极细边',v:{bg:'#000',pane:'rgba(10,10,12,.9)',cardbg:'#0a0a0c',edge:'rgba(255,255,255,.18)',line:'#18181a',
  t1:'#fff',t2:'#c8c8c8',t3:'#6a6a6a',ctlBg:'rgba(255,255,255,.06)',ctlEdge:'rgba(255,255,255,.18)',segOn:'rgba(255,255,255,.16)',
  fog1:'#0d0d0f',fog2:'#0a0a0c',capBg:'rgba(0,0,0,.92)',
  rad:'4px',radc:'3px',radPill:'4px',radRk:'4px',radTab:'4px',radTabI:'3px',radChk:'2px',radBtn:'4px',radMenu:'4px',
  blur:'18px',sat:'160%',paneBw:'1px',cardBw:'1px',paneSh:'none',cardSh:'0 0 0 1px rgba(255,255,255,.16)',cardShSel:'0 0 0 2px #c8f050',
  menuSh:'0 0 0 1px rgba(255,255,255,.18)',gap:'10px',barH:'38px'},
  why:'纯黑底 + <code>4px</code> 小圆角 + 白 <code>18%</code> 极细边：对比最高，缩略图最跳，界面本身退到后面。'},
 {n:'雾玻璃',d:'纱回来 + 发丝边 + 双层影',v:{pane:'rgba(18,22,29,.72)',blur:'34px',sat:'180%',edge:'rgba(255,255,255,.16)',paneBw:'1px',
  paneSh:'0 24px 50px -20px rgba(0,0,0,.9)',menuSh:'0 26px 54px -20px rgba(0,0,0,.95)',
  cardSh:'0 0 0 1px rgba(255,255,255,.08),0 10px 24px -14px rgba(0,0,0,.9)',cardShSel:'0 0 0 2px #c8f050,0 18px 34px -12px rgba(0,0,0,.95)',
  rad:'20px',radc:'10px',radPill:'999px',radRk:'12px',radTab:'9px',radTabI:'7px',radChk:'4px',radBtn:'10px',radMenu:'14px',gap:'14px',
  },why:'专门回答"纱要不要恢复"：磨砂<code>34px</code> + 纱<code>α .72</code> + 发丝边<code>白 16%</code> + 双层落地影。和你现在只差纱和影。'},

 {n:'硬边',d:'0 圆角 · 2px 实线框 · 无影',v:{rad:'0px',radc:'0px',radPill:'0px',radRk:'0px',radTab:'0px',radTabI:'0px',radChk:'0px',radBtn:'0px',radMenu:'0px',
  paneBw:'2px',cardBw:'2px',edge:'#2b323c',blur:'0px',pane:'rgba(16,19,25,.96)',paneSh:'none',menuSh:'none',
  cardSh:'0 0 0 2px #2b323c',cardShSel:'0 0 0 3px #c8f050',gap:'8px',barH:'38px',
  },why:'彻底不用圆角：面板<code>0</code>半径、边框<code>2px</code>实线、阴影全关。层次全靠框线切。'},

 {n:'轻影',d:'不描边 · 全靠阴影',v:{paneBw:'0px',edge:'transparent',cardBw:'0px',blur:'30px',sat:'170%',pane:'rgba(20,24,31,.6)',
  paneSh:'0 18px 40px -18px rgba(0,0,0,.9),0 4px 10px -6px rgba(0,0,0,.7)',menuSh:'0 26px 54px -20px rgba(0,0,0,.95)',
  cardSh:'0 6px 16px -10px rgba(0,0,0,.9)',cardShSel:'0 0 0 2px #c8f050,0 22px 40px -18px rgba(0,0,0,.95)',
  rad:'16px',radc:'12px',radPill:'999px',radRk:'11px',radTab:'10px',radTabI:'8px',radChk:'4px',radBtn:'12px',radMenu:'12px',gap:'14px',
  },why:'一条描边都不要，层次全交给双层阴影。边界靠"浮起来"表达，不靠线。'},

 {n:'中性一档',d:'完全无彩色 · 纯明度',v:{bg:'#0d0f12',pane:'rgba(26,29,34,.9)',cardbg:'#191c21',edge:'rgba(255,255,255,.1)',
  acc:'#e8eef4',accInk:'#0d0f12',accSoft:'rgba(255,255,255,.14)',ctlBg:'rgba(255,255,255,.06)',ctlEdge:'rgba(255,255,255,.1)',
  segOn:'rgba(255,255,255,.16)',fog1:'#1a1e24',fog2:'#141820',blur:'0px',rad:'10px',radc:'8px',radPill:'999px',radRk:'8px',radTab:'8px',
  radTabI:'6px',radChk:'3px',radBtn:'8px',radMenu:'10px',paneBw:'1px',paneSh:'0 16px 34px -20px rgba(0,0,0,.8)',
  cardSh:'0 0 0 1px rgba(255,255,255,.08)',cardShSel:'0 0 0 2px #e8eef4',menuSh:'0 20px 44px -22px rgba(0,0,0,.9)',gap:'12px',
  },why:'界面里<b>一支彩色都没有</b>：强调色换成近白，选中、滑块、格式格全靠明度差。'},

 {n:'双色',d:'黄绿管当前 + 青管可点',v:{acc:'#c8f050',ctlBg:'rgba(74,214,224,.09)',ctlEdge:'rgba(74,214,224,.18)',segOn:'rgba(74,214,224,.18)',
  accSoft:'rgba(200,240,80,.16)',pane:'rgba(18,24,30,.7)',blur:'26px',sat:'180%',edge:'rgba(255,255,255,.13)',paneBw:'1px',
  rad:'14px',radc:'10px',radPill:'999px',radRk:'10px',radTab:'10px',radTabI:'7px',radChk:'4px',radBtn:'10px',radMenu:'12px',
  paneSh:'0 18px 40px -20px rgba(0,0,0,.85)',cardSh:'0 0 0 1px rgba(255,255,255,.08)',cardShSel:'0 0 0 2px #c8f050',
  menuSh:'0 24px 50px -22px rgba(0,0,0,.9)',gap:'13px',
  },why:'两支强调色分工：<b>黄绿管"当前"</b>（格式格、进度、滑块），<b>青管"可点"</b>（控件底、输入框边）。'},

 {n:'单点强调',d:'全灰界面 · 只一处彩色',v:{bg:'#101215',pane:'rgba(24,27,31,.9)',cardbg:'#1a1d21',t1:'#e6e9ec',t2:'#a8aeb5',t3:'#6b7278',
  edge:'rgba(255,255,255,.09)',ctlBg:'rgba(255,255,255,.05)',ctlEdge:'rgba(255,255,255,.09)',segOn:'rgba(255,255,255,.12)',
  accSoft:'rgba(255,255,255,.1)',fog1:'#181c21',fog2:'#131619',blur:'0px',paneBw:'1px',rad:'10px',radc:'8px',radPill:'999px',radRk:'8px',
  radTab:'8px',radTabI:'6px',radChk:'3px',radBtn:'10px',radMenu:'10px',paneSh:'0 14px 30px -18px rgba(0,0,0,.8)',
  cardSh:'0 0 0 1px rgba(255,255,255,.07)',cardShSel:'0 0 0 2px rgba(255,255,255,.6)',menuSh:'0 18px 40px -20px rgba(0,0,0,.9)',gap:'12px',
  },why:'整个界面只有<b>「开始转换」那一枚按钮</b>是彩色，连选中框都改成白色。'},

 {n:'密排',d:'缝 8 · 卡片 118 · 一屏多放 40%',v:{gap:'8px',cardH:'118px',cellW:'124px',fCard:'10.5px',barH:'36px',dkH:'30px',rkS:'34px',
  railGap:'3px',railW:'48px',inspW:'300px',inspPad:'10px',rad:'10px',radc:'6px',radRk:'7px',radPill:'999px',radTab:'7px',radTabI:'5px',
  radChk:'3px',radBtn:'7px',radMenu:'9px',blur:'24px',sat:'170%',pane:'rgba(20,24,30,.7)',paneBw:'1px',edge:'rgba(255,255,255,.12)',
  paneSh:'0 16px 34px -18px rgba(0,0,0,.85)',menuSh:'0 20px 44px -20px rgba(0,0,0,.9)',cardSh:'0 0 0 1px rgba(255,255,255,.07)',
  cardShSel:'0 0 0 2px #c8f050',wallPad:'58px 16px 76px 62px',inset:'8px',topL:'62px',topW:'700px',
  },why:'密度优先：缝<code>8px</code>、卡片<code>118px</code>、字号<code>10.5</code>、左栏收到<code>48</code>宽。'},

 {n:'疏朗',d:'缝 24 · 卡片 196 · 大内衬',v:{gap:'24px',cardH:'196px',cellW:'196px',fCard:'12.5px',barH:'50px',dkH:'42px',rkS:'48px',
  railGap:'10px',railW:'76px',inspW:'330px',inspPad:'20px',rad:'24px',radc:'16px',radRk:'15px',radPill:'999px',radTab:'14px',radTabI:'11px',
  radChk:'6px',radBtn:'16px',radMenu:'18px',blur:'30px',sat:'175%',pane:'rgba(20,24,31,.66)',paneBw:'1px',edge:'rgba(255,255,255,.14)',
  paneSh:'0 26px 56px -24px rgba(0,0,0,.9)',cardSh:'0 0 0 1px rgba(255,255,255,.08),0 14px 30px -18px rgba(0,0,0,.9)',
  cardShSel:'0 0 0 2px #c8f050,0 26px 46px -18px rgba(0,0,0,.95)',menuSh:'0 30px 66px -26px rgba(0,0,0,.95)',
  wallPad:'78px 34px 130px 106px',inset:'20px',topL:'106px',topW:'820px',
  },why:'反过来放宽：缝<code>24px</code>、卡片<code>196</code>见方、内衬<code>20</code>、圆角<code>24</code>。'},

 {n:'通栏',d:'顶条与底坞通宽 · 不浮',v:{top:'full',dock:'full',paneBw:'0px',edge:'rgba(255,255,255,.1)',blur:'26px',sat:'170%',
  pane:'rgba(16,20,26,.9)',barH:'46px',rad:'0px',radPill:'999px',radRk:'9px',radTab:'9px',radTabI:'7px',radChk:'4px',radBtn:'10px',
  radMenu:'12px',radc:'10px',paneSh:'none',menuSh:'0 22px 46px -22px rgba(0,0,0,.9)',gap:'13px',inset:'12px',
  wallPad:'58px 20px 76px 84px',railT:'58px',cardSh:'0 0 0 1px rgba(255,255,255,.08)',cardShSel:'0 0 0 2px #c8f050',
  },why:'顶栏和底坞不再浮成胶囊，改成<b>贴边通宽条</b>，用一条分隔线划界。控件位置永远固定。'},

 {n:'悬浮',d:'现状浮胶囊 + 最强落地影',v:{paneBw:'1px',edge:'rgba(255,255,255,.12)',blur:'30px',sat:'180%',pane:'rgba(18,22,28,.66)',
  paneSh:'0 34px 60px -22px rgba(0,0,0,.95),0 8px 18px -10px rgba(0,0,0,.8)',menuSh:'0 34px 60px -22px rgba(0,0,0,.95)',
  cardSh:'0 0 0 1px rgba(255,255,255,.08),0 16px 30px -16px rgba(0,0,0,.95)',cardShSel:'0 0 0 2px #c8f050,0 30px 50px -20px rgba(0,0,0,1)',
  rad:'20px',radc:'12px',radPill:'999px',radRk:'12px',radTab:'9px',radTabI:'7px',radChk:'4px',radBtn:'12px',radMenu:'14px',gap:'14px',
  },why:'还是浮胶囊，但落地影拉到最重（<code>0 34px 60px -22px</code> 双层）。这一版赌"浮得高"。'},

 {n:'亮边',d:'只靠一层层白边切区',v:{bg:'#0c0e12',pane:'rgba(255,255,255,.05)',cardbg:'rgba(255,255,255,.04)',edge:'rgba(255,255,255,.22)',
  paneBw:'1px',cardBw:'1px',blur:'0px',paneSh:'none',menuSh:'none',t1:'#f0f3f7',t2:'#b6bfc9',t3:'#78828d',ctlBg:'rgba(255,255,255,.07)',
  ctlEdge:'rgba(255,255,255,.2)',segOn:'rgba(255,255,255,.16)',fog1:'transparent',fog2:'transparent',capBg:'rgba(6,8,10,.85)',
  rad:'14px',radc:'10px',radPill:'999px',radRk:'10px',radTab:'10px',radTabI:'7px',radChk:'4px',radBtn:'10px',radMenu:'12px',
  cardSh:'0 0 0 1px rgba(255,255,255,.18)',cardShSel:'0 0 0 2px #c8f050',gap:'12px',
  },why:'磨砂和阴影全关，界面只剩<b>一层比一层亮的白边</b>把区块切开（面板<code>白 22%</code>、控件<code>白 20%</code>）。'},

 {n:'暗缝',d:'2px 纯黑压缝（Lapce 路）',v:{bg:'#0a0c0e',pane:'rgba(17,20,24,.96)',cardbg:'#12151a',edge:'#000',line:'#000',
  paneBw:'2px',cardBw:'2px',blur:'0px',paneSh:'none',menuSh:'none',t1:'#e7ebf0',t2:'#a3abb4',t3:'#6a727b',ctlBg:'#0e1114',ctlEdge:'#000',
  segOn:'#252b33',fog1:'transparent',fog2:'transparent',capBg:'rgba(4,5,7,.9)',rad:'8px',radc:'6px',radPill:'999px',radRk:'6px',
  radTab:'8px',radTabI:'5px',radChk:'3px',radBtn:'8px',radMenu:'8px',cardSh:'0 0 0 2px #000',cardShSel:'0 0 0 2px #c8f050',gap:'6px',barH:'40px',
  },why:'照 Lapce 的做法：分隔不用亮线，用<b>2px 纯黑压缝</b>隔开区块，零磨砂零阴影，只推明度。'}

];

const BASE = { rad:'20px',radc:'10px',radPill:'999px',radRk:'12px',radTab:'9px',radTabI:'7px',radChk:'4px',radBtn:'10px',radMenu:'14px',
  blur:'26px',sat:'170%',paneBw:'1px',cardBw:'0px',barH:'44px',dkH:'36px',rkS:'38px',railGap:'6px',railW:'56px',
  inset:'12px',topL:'78px',topW:'760px',wbW:'150px',inspW:'286px',inspPad:'12px',gap:'12px',cardH:'142px',cellW:'150px',
  fCard:'11.5px',fCrumb:'12.5px',paneSh:'none',menuSh:'none',cardEdge:'transparent',selEdge:'transparent',rkBg:'transparent',
  cardSh:'0 1px 0 rgba(255,255,255,.06) inset,0 10px 24px -14px rgba(0,0,0,.85)',
  cardShSel:'0 0 0 2px #c8f050,0 18px 34px -12px rgba(0,0,0,.9)',
  wallPad:'66px 24px 106px 78px',railT:'66px',top:'pill',dock:'pill' };

const IMGS=['linear-gradient(150deg,#3a5f7a,#1b2c3a 60%,#6d5a3a)','linear-gradient(200deg,#7a4f3a,#2a1f1a 70%)',
 'linear-gradient(120deg,#2f4a3a,#101a14 65%,#4a6a52)','radial-gradient(140px 90px at 30% 25%,#5a6a86,#141a24 70%)',
 'linear-gradient(160deg,#6a5a7a,#1a1622 70%)','linear-gradient(90deg,#3a5a5a,#0f1a1a 60%,#7a8a6a)',
 'radial-gradient(150px 90px at 70% 30%,#86643a,#181410 72%)','linear-gradient(210deg,#4a4f6a,#12141f 65%)',
 'linear-gradient(140deg,#2a4a3f,#0d1a16 70%,#5a7a6a)','linear-gradient(180deg,#6a4a52,#1a1216 68%)',
 'linear-gradient(120deg,#3a4a6a,#10141f 66%)','radial-gradient(120px 100px at 40% 60%,#4a6a5a,#0f1512 72%)'];
const NAMES=['DSC_0417','shot_test','P1020338','sim_tab','render_02','IMG_2214','banner_final','scan001','photo_a7','cover','loop_02','leaf_macro'];
const SIZES=['6.2M','800×800','4.1M','2250×1350','12M','3.4M','800×360','3508×2480','2.9M','1000×1500','1.1M','5.4M'];

function win(i){
  const w = W[i];
  const b = Object.assign({}, BASE, w.v || {});
  const c = Object.assign({}, D, w.pal || {}, w.v || {});
  const st = [];
  for (const k in b) st.push('--' + k + ':' + b[k]);
  for (const k in c) st.push('--' + k + ':' + c[k]);
  const noFog = (b.fog === 'none' || c.fog1 === 'transparent') ? ' noFog' : '';
  const top = b.top === 'full'
    ? '<div class="fullbar"><span class="bc"><b>G:</b><i>/</i>AI_World<i>/</i>我的项目<i>/</i>Xsee<i>/</i><b>图库 · 交付</b></span>'
      + '<span class="sarc">⌕<input value="DSC_"></span><span class="seg"><u class="on">▦</u><u>▤</u><u>≣</u><u>▥</u></span>'
      + '<span class="zl">−<span class="tk"><i></i></span>+</span><span class="wbtns"><u>≡</u><span class="sep"></span><u>−</u><u>□</u><u>✕</u></span></div>'
    : '<div class="pill top pane"><span class="bc"><b>G:</b><i>/</i>AI_World<i>/</i>我的项目<i>/</i>Xsee<i>/</i><b>图库 · 交付</b></span>'
      + '<span class="sarc">⌕<input value="DSC_"></span><span class="seg"><u class="on">▦</u><u>▤</u><u>≣</u><u>▥</u></span>'
      + '<span class="zl">−<span class="tk"><i></i></span>+</span></div>'
      + '<div class="pill wb pane"><span class="wbtns"><u>≡</u><span class="sep"></span><u>−</u><u>□</u><u>✕</u></span></div>';
  let cards = '';
  for (let j = 0; j < 42; j++)
    cards += '<div class="ti' + (j === 1 ? ' sel' : '') + '"><div class="im" style="background:' + IMGS[j % 12] + '"></div>'
      + '<div class="cap2"><b>' + NAMES[j % 12] + (j > 11 ? '_' + (j - 11) : '') + '</b><s>' + SIZES[j % 12] + '</s></div></div>';
  return '<div class="win" style="' + st.join(';') + '">'
    + '<div class="wall' + noFog + '"><div class="fog"></div>' + cards + '</div>' + top
    + '<div class="rail pane"><div class="rk on">▤</div><div class="rk">◇</div><div class="rk">⌕</div><div class="rk">▣</div>'
      + '<div class="rk">✎</div><div class="rk end">⚙</div></div>'
    + '<div class="insp pane"><div class="ipt"><u>整理</u><u class="on">转换</u><u>预览</u><u>搜图</u></div>'
      + '<div class="ihd"><b>批量转换</b><s>18 张已选</s></div><div class="isecl">输出格式</div>'
      + '<div class="ifmt"><u class="on">JPG</u><u>PNG</u><u>WEBP</u><u>AVIF</u></div><div class="isecl">参数</div>'
      + '<div class="irow"><span>质量</span><span class="isl"><u style="width:82%"></u><b style="left:82%"></b></span><span class="ivv">82</span></div>'
      + '<div class="irow"><span>长边</span><span class="isl"><u style="width:46%"></u><b style="left:46%"></b></span><span class="ivv">2560</span></div>'
      + '<div class="irow"><span>输出</span><span class="iin">G:\\输出\\交付</span></div>'
      + '<div class="irow"><span>同名</span><span class="ipt" style="margin:0"><u>询问</u><u class="on">改名</u><u>覆盖</u></span></div>'
      + '<div class="ick"><i class="on">✓</i>嵌入颜色配置文件</div><div class="ick"><i></i>转换后删除源文件</div>'
      + '<div class="iprog"><span>11/18</span><span class="b"><i></i></span><span>00:41</span></div>'
      + '<div class="igo">开始转换</div></div>'
    + '<div class="dock pane' + (b.dock === 'full' ? ' full' : '') + '"><div class="dk">⧉</div><div class="dk">→</div><div class="dk">✕</div>'
      + '<span class="dsep"></span><div class="dk">✂</div><div class="dk">⟳</div><div class="dk">▥</div>'
      + '<div class="dstat"><b>18</b> 张 · <b>242.8 MB</b></div></div>'
    + '<div class="menu"><div class="mi">打开<s>Enter</s></div><div class="mi">设为壁纸</div><div class="msp"></div>'
      + '<div class="mi">复制到…<s>Ctrl C</s></div><div class="mi">批量转换…</div><div class="mi">重命名<s>F2</s></div></div></div>';
}

let out = '<div class="xroot"><style>' + CSS + '</style>'
  + '<h1>Xsee 主界面 · 20 版细节方案（纯静态，逐版大图）</h1>'
  + '<p class="lead"><b>大布局锁死</b>：顶栏、左栏图标轨、缩略图网格、底坞、右栏批量转换页、右键菜单——五块一列都不删。'
  + '20 版只差六个细节维度：<b>圆角 / 配色基调 / 玻璃（磨砂半径·纱·饱和）/ 层次靠什么（明度·亮边·阴影·黑缝）/ 密度 / 强调色支数</b>。'
  + '每版一张 50% 缩放的完整窗口，往下滚逐版看。第 1 版是你现在的样子当基准。'
  + '<b>图标位是占位符</b>（落地换 Fluent System Icons），<b>网格图是渐变占位</b>，所以"哪版让图最好看"要落到程序里拍图才算。</p>';
const argv = (k, d) => { const i = process.argv.indexOf(k); return i > 0 ? process.argv[i + 1] : d; };
const FROM = Number(argv('--from', 0)), TO = Number(argv('--to', W.length));
W.slice(FROM, TO).forEach((w, i0) => {
  const i = FROM + i0;
  const b = Object.assign({}, BASE, w.v || {}), c = Object.assign({}, D, w.pal || {}, w.v || {});
  const spec = '圆角 面板<code>' + b.rad + '</code> 卡片<code>' + b.radc + '</code> · 磨砂<code>' + b.blur + '</code> 饱和<code>' + b.sat
    + '</code> · 纱<code>' + c.pane + '</code> · 描边<code>' + b.paneBw + ' ' + c.edge + '</code> · 落地影<code>'
    + (b.paneSh === 'none' ? '无' : '有') + '</code> · 缝<code>' + b.gap + '</code> 卡片高<code>' + b.cardH + '</code> · 强调色<code>' + c.acc + '</code>';
  out += '<div class="vwrap"><div class="vh"><span class="no">' + (i + 1) + '</span><span class="nm">' + w.n + '</span>'
    + '<span class="ds">' + w.d + '</span></div>'
    + '<p class="why">' + (w.why || '') + '<br>' + spec + '</p>'
    + '<div class="frame">' + win(i) + '</div></div>';
});
out += '</div>';
const OUT2 = argv('--out', OUT);
fs.writeFileSync(OUT2, out);
console.log('written bytes=' + Buffer.byteLength(out) + ' -> ' + OUT2);

// --png：每版单独一页、按他实机分辨率出大图（2048x1152 设计像素 × 1.25 = 2560x1440 物理像素）
if (process.argv.includes('--png')) {
  const DIR = 'G:/AI_World/我的项目/Xsee/src_glass_look/design/20版';
  fs.mkdirSync(DIR, { recursive: true });
  const Z = argv('--zoom', '1.365333');
  const names = [];
  W.forEach((w, i) => {
    const nn = String(i + 1).padStart(2, '0');
    const page = '<!doctype html><html><head><meta charset="utf-8"><style>html,body{margin:0;padding:0;background:#000}'
      + CSS + '\n.xroot{padding:0}\n.xroot .win{zoom:' + Z + ';width:1500px;height:846px}</style></head><body><div class="xroot">'
      + win(i) + '</div></body></html>';
    fs.writeFileSync(DIR + '/v' + nn + '.html', page);
    names.push(nn + '	' + w.n);
  });
  console.log(names.join('\n'));
}
