/* Nest Program — stand-in cover art generator.
   Original, stylised placeholder covers (not the retail box art). The real
   launcher swaps these for the player's own box-art files. */
(function(){
const NS='http://www.w3.org/2000/svg';
let uid=0;

/* ---------- mech silhouettes (front view, origin top-centre, ~140 tall) ---------- */
function mirror(pts){return pts.map(([x,y])=>[-x,y]);}
function P(pts,attrs){return `<polygon points="${pts.map(p=>p.join(',')).join(' ')}" ${attrs||''}/>`;}
function mech(o){
  const {type='biped',fill='#05070b',rim='#3fb4ff',eye='#3fb4ff',weapon='rifle',back='pods',blade=false,id}=o;
  const parts=[];
  const add=(pts)=>{parts.push(pts);parts.push(mirror(pts));};
  // head
  parts.push([[-8,6],[8,6],[10,14],[6,20],[-6,20],[-10,14]]);
  // core
  parts.push([[-20,19],[20,19],[29,30],[24,42],[16,53],[-16,53],[-24,42],[-29,30]]);
  // shoulders
  add([[-44,16],[-23,17],[-22,38],[-38,41],[-47,30]]);
  // arms
  add([[-41,41],[-32,41],[-32,66],[-41,68]]);
  add([[-45,66],[-30,66],[-31,74],[-33,90],[-43,90],[-46,74]]);
  // waist
  parts.push([[-13,52],[13,52],[15,61],[-15,61]]);
  if(type==='biped'){
    add([[-19,59],[-6,59],[-9,86],[-21,88]]);
    add([[-25,85],[-8,85],[-7,104],[-11,127],[-24,127],[-28,104]]);
    add([[-30,126],[-6,126],[-3,135],[-34,135]]);
  }else if(type==='rj'){ // reverse joint
    add([[-21,59],[-7,59],[-22,84],[-36,86]]);
    add([[-38,83],[-24,82],[-12,122],[-24,124]]);
    add([[-30,122],[-6,122],[-4,131],[-34,131]]);
  }else if(type==='quad'){
    add([[-24,60],[-10,60],[-46,92],[-58,88]]);
    add([[-60,86],[-46,90],[-62,132],[-74,132]]);
    add([[-18,62],[-6,62],[-20,96],[-30,94]]);
    add([[-32,93],[-20,95],[-24,128],[-34,128]]);
  }else if(type==='tank'){
    parts.push([[-40,62],[40,62],[46,104],[-46,104]]);
    add([[-50,98],[-14,98],[-14,118],[-46,118]]);
  }
  // back weapons
  if(back==='pods'){ add([[-46,0],[-28,0],[-26,15],[-46,15]]); }
  if(back==='cannon'){ parts.push([[-34,12],[-26,8],[-8,-34],[-14,-38]]); parts.push([[34,12],[26,8],[8,-34],[14,-38]]); }
  if(back==='radar'){ parts.push([[26,14],[32,12],[44,-14],[38,-16]]); }
  // weapons
  if(weapon==='rifle') parts.push([[34,80],[52,76],[86,100],[80,108],[50,90],[37,92]]);
  if(weapon==='bazooka') parts.push([[30,72],[56,70],[98,108],[86,118],[50,92],[32,92]]);
  const poly=parts.map(p=>P(p)).join('');
  const shade=`<g fill="url(#mshade${id})">${poly}</g>`;
  const lines=`<g stroke="${rim}" stroke-opacity=".5" stroke-width=".7" fill="none"><path d="M-16 28 L-6 46 M16 28 L6 46 M-23 34 H23 M-40 24 L-26 24 M40 24 L26 24 M-15 100 H-6 M15 100 H6"/></g>`;
  let bladeSvg='';
  if(blade){bladeSvg=`<polygon points="-41,90 -36,90 -70,148 -74,146" fill="${rim}" opacity=".95" filter="url(#glow${id})"/><polygon points="-40,90 -37,90 -71,146 -72,145" fill="#fff"/>`;}
  return `<g fill="${fill}" stroke="${rim}" stroke-width=".9" stroke-opacity=".55" stroke-linejoin="round">${poly}</g>${shade}${lines}
  ${bladeSvg}
  <rect x="-6" y="11.5" width="12" height="3" fill="${eye}" filter="url(#glow${id})"/>
  <rect x="-5" y="12" width="10" height="2" fill="#fff"/>`;
}

/* ---------- scenes ---------- */
function rnd(seed){let s=(seed*9973)%2147483647||1;return()=>(s=(s*16807)%2147483647)/2147483647;}
function scene(t,w,h,id){
  const a=t.acc, r=rnd(t.seed||7); let s='';
  switch(t.scene){
  case 'tunnel':
    for(let i=0;i<9;i++){const k=1-i*.1, ww=w*1.1*k, hh=h*.9*k; s+=`<rect x="${(w-ww)/2}" y="${h*.62-hh*.62}" width="${ww}" height="${hh}" rx="${ww/2}" fill="none" stroke="${a}" stroke-opacity="${.08+i*.05}" stroke-width="${6-i*.5}"/>`;}
    for(let i=0;i<26;i++){s+=`<circle cx="${r()*w}" cy="${h*.15+r()*h*.5}" r="${.8+r()*1.6}" fill="${a}" opacity="${.3+r()*.6}"/>`;}
    s+=`<rect x="0" y="${h*.74}" width="${w}" height="${h*.26}" fill="url(#floor${id})"/>`;break;
  case 'phantasma':
    s+=`<circle cx="${w/2}" cy="${h*.42}" r="${w*.55}" fill="url(#rg${id})"/>`;
    for(let i=1;i<8;i++) s+=`<circle cx="${w/2}" cy="${h*.42}" r="${i*w*.09}" fill="none" stroke="${a}" stroke-opacity="${.5-i*.06}" stroke-dasharray="${i%2?'2 6':'30 10'}"/>`;
    for(let i=0;i<5;i++) s+=`<rect x="0" y="${h*(.55+i*.08)}" width="${w}" height="${h*.05}" fill="#fff" opacity="${.03+i*.01}"/>`;break;
  case 'arena':
    for(let i=0;i<5;i++){const x=w*(.1+i*.2); s+=`<polygon points="${x-6},0 ${x+6},0 ${w/2+(x-w/2)*.3+40},${h} ${w/2+(x-w/2)*.3-40},${h}" fill="url(#beam${id})" opacity=".55"/>`;}
    s+=`<text x="${w/2}" y="${h*.42}" text-anchor="middle" font-family="Orbitron" font-weight="900" font-size="${w*.62}" fill="none" stroke="${a}" stroke-opacity=".22" stroke-width="2">01</text>`;
    s+=`<ellipse cx="${w/2}" cy="${h*.9}" rx="${w*.6}" ry="${h*.08}" fill="${a}" opacity=".18"/>`;break;
  case 'mars': case 'deimos': {
    const moonX = t.scene==='mars'? w*.84 : w*.16, moonR = t.scene==='mars'? w*.09 : w*.06;
    for(let i=0;i<60;i++) s+=`<circle cx="${r()*w}" cy="${r()*h*.6}" r="${r()*1.1+.2}" fill="#fff" opacity="${.3+r()*.7}"/>`;
    s+=`<ellipse cx="${w/2}" cy="${h*1.32}" rx="${w*1.3}" ry="${h*.62}" fill="url(#planet${id})"/>`;
    s+=`<ellipse cx="${w/2}" cy="${h*1.32}" rx="${w*1.3}" ry="${h*.62}" fill="none" stroke="${t.acc2||'#ffb070'}" stroke-opacity=".7" stroke-width="2"/>`;
    s+=`<ellipse cx="${w/2}" cy="${h*.34}" rx="${w*.7}" ry="${h*.06}" transform="rotate(${t.scene==='mars'?-14:14} ${w/2} ${h*.34})" fill="none" stroke="${a}" stroke-width="2" ${t.scene==='deimos'?'stroke-dasharray="7 6"':''} opacity=".8"/>`;
    s+=`<circle cx="${moonX}" cy="${h*.42}" r="${moonR}" fill="${t.scene==='mars'?'#9aa3ad':'#c9c3cf'}"/><circle cx="${moonX+moonR*.3}" cy="${h*.42-moonR*.2}" r="${moonR*.35}" fill="#000" opacity=".25"/><path d="M${moonX-moonR} ${h*.42} a${moonR} ${moonR} 0 0 0 ${moonR*2} 0" fill="#000" opacity=".35"/>`;
    break;}
  case 'layers':
    for(let i=0;i<14;i++){const y=h*(.08+i*.065); s+=`<rect x="0" y="${y}" width="${w}" height="${2+i*.4}" fill="${a}" opacity="${.07+(i%3)*.05}"/>`;}
    for(let i=0;i<12;i++){const x=w*(i/11); s+=`<line x1="${w/2}" y1="${h*.4}" x2="${x*1.6-w*.3}" y2="${h}" stroke="${a}" stroke-opacity=".14"/>`;}
    for(let i=0;i<8;i++){s+=`<rect x="${r()*w}" y="${h*.1+r()*h*.4}" width="${10+r()*40}" height="${3}" fill="${a}" opacity=".5"/>`;}break;
  case 'silent':
    s+=`<rect x="0" y="${h*.66}" width="${w}" height="${h*.34}" fill="#f4f7fa"/><line x1="0" y1="${h*.66}" x2="${w}" y2="${h*.66}" stroke="${a}" stroke-width="1.5"/>`;
    s+=`<circle cx="${w*.5}" cy="${-h*.9}" r="${h*1.2}" fill="none" stroke="${a}" stroke-opacity=".25" stroke-dasharray="1 5" stroke-width="2"/>`;
    s+=`<rect x="${w*.72}" y="${h*.16}" width="18" height="6" fill="${a}" opacity=".7"/><rect x="${w*.72-14}" y="${h*.16+1}" width="12" height="4" fill="${a}" opacity=".35"/><rect x="${w*.72+20}" y="${h*.16+1}" width="12" height="4" fill="${a}" opacity=".35"/>`;
    for(let i=0;i<70;i++) s+=`<circle cx="${r()*w}" cy="${r()*h}" r="${r()*1.3+.3}" fill="#fff" opacity="${.5+r()*.5}"/>`;break;
  case 'nexus':
    s+=`<circle cx="${w*.38}" cy="${h*.38}" r="${w*.34}" fill="none" stroke="${a}" stroke-width="10" opacity=".85"/><circle cx="${w*.62}" cy="${h*.38}" r="${w*.34}" fill="none" stroke="#5f8bff" stroke-width="10" opacity=".55"/>`;
    s+=`<circle cx="${w*.38}" cy="${h*.38}" r="${w*.27}" fill="none" stroke="${a}" stroke-width="1" opacity=".5" stroke-dasharray="3 4"/>`;break;
  case 'nine':
    for(let i=0;i<20;i++) s+=`<line x1="${i*w/19}" y1="0" x2="${i*w/19}" y2="${h}" stroke="#fff" stroke-opacity=".05"/><line x1="0" y1="${i*h/19}" x2="${w}" y2="${i*h/19}" stroke="#fff" stroke-opacity=".05"/>`;
    for(let i=0;i<9;i++){const x=w*(.08+i*.1); s+=`<polygon points="${x},${h*.08} ${x+10},${h*.08} ${x-14},${h*.42} ${x-24},${h*.42}" fill="${a}" opacity="${i==8?1:.35+i*.05}"/>`;}break;
  case 'formula':
    for(let i=0;i<16;i++){const y=h*.6+Math.pow(i/15,1.8)*h*.4; s+=`<line x1="0" y1="${y}" x2="${w}" y2="${y}" stroke="${a}" stroke-opacity=".4"/>`;}
    for(let i=-10;i<=10;i++) s+=`<line x1="${w/2+i*8}" y1="${h*.6}" x2="${w/2+i*60}" y2="${h}" stroke="${a}" stroke-opacity=".4"/>`;
    s+=`<rect x="0" y="0" width="${w}" height="${h*.6}" fill="url(#rg${id})" opacity=".6"/>`;
    s+=`<text x="${w*.95}" y="${h*.5}" text-anchor="end" font-family="Orbitron" font-weight="900" font-size="${w*.5}" fill="${t.acc2}" opacity=".18" font-style="italic">FF</text>`;break;
  case 'raven':
    s+=`<circle cx="${w*.5}" cy="${h*.4}" r="${w*.36}" fill="${a}" opacity=".9"/><circle cx="${w*.5}" cy="${h*.4}" r="${w*.42}" fill="none" stroke="${a}" stroke-opacity=".3" stroke-width="10"/>`;
    for(let i=0;i<16;i++){const x=r()*w,y=r()*h,rot=r()*360,sc=.5+r()*1.2; s+=`<g transform="translate(${x} ${y}) rotate(${rot}) scale(${sc})"><path d="M0 -14 C6 -6 6 6 0 14 C-4 6 -4 -6 0 -14Z" fill="#000"/><line x1="0" y1="-14" x2="0" y2="18" stroke="#000"/></g>`;}break;
  }
  return s;
}

/* ---------- full cover ---------- */
function coverSVG(t, fonts){
  const id='c'+(uid++);
  const W=300, H= t.plat==='PS1'?300 : t.plat==='PS2'?424 : 510;
  let x0=0,y0=0,aw=W,ah=H, frame='';
  if(t.plat==='PS2'){ y0=26; ah=H-26;
    frame=`<rect width="${W}" height="26" fill="#0a0a0c"/><text x="12" y="18.5" font-family="Orbitron" font-weight="900" font-size="13" font-style="italic" fill="#fff" letter-spacing="1">PS2</text><rect x="60" y="12" width="${W-72}" height="1" fill="#fff" opacity=".35"/>`;}
  if(t.plat==='PS1'){ x0=22; aw=W-22;
    frame=`<rect width="22" height="${H}" fill="#0a0a0c"/><text transform="translate(15 ${H-12}) rotate(-90)" font-family="Orbitron" font-weight="900" font-size="11" fill="#fff" letter-spacing="2">PS1</text><rect x="9" y="12" width="4" height="4" fill="${t.acc}"/>`;}
  if(t.plat==='PSP'){ y0=30; ah=H-30;
    frame=`<rect width="${W}" height="30" fill="#e9ecef"/><text x="12" y="21" font-family="Orbitron" font-weight="900" font-size="15" fill="#111" letter-spacing="3">PSP</text><text x="${W-12}" y="20" text-anchor="end" font-family="Rajdhani" font-weight="700" font-size="11" fill="#111" letter-spacing="2">PORTABLE</text>`;}
  const dark=!t.light;
  const titleCol=t.light?'#0d1b2c':'#ffffff';
  const sub=t.sub||'';
  // title block
  const top = t.titlePos!=='bottom';
  const ty = top ? y0+ah*.12 : y0+ah*.80;
  const big = t.subBig || (sub.length<=2);
  let title=`<g font-family="Orbitron" text-anchor="middle">
    <text x="${x0+aw/2}" y="${ty}" font-weight="900" font-size="${aw*.083}" letter-spacing="${aw*.012}" fill="${titleCol}">ARMORED CORE</text>
    <rect x="${x0+aw*.18}" y="${ty+7}" width="${aw*.64}" height="2" fill="${t.acc}"/>`;
  if(big) title+=`<text x="${x0+aw/2}" y="${ty+aw*.36}" font-weight="900" font-size="${aw*.36}" fill="${t.subCol||t.acc}" stroke="${titleCol}" stroke-width="1.2" font-style="italic">${sub}</text>`;
  else{ const fs=Math.min(aw*.11, aw*1.25/sub.length); title+=`<text x="${x0+aw/2}" y="${ty+12+fs}" font-family="Rajdhani" font-weight="700" font-size="${fs}" letter-spacing="${fs*.12}" fill="${t.subCol||t.acc}">${sub}</text>`; }
  if(t.tag) title+=`<text x="${x0+aw/2}" y="${top? ty-aw*.07 : ty-aw*.08}" font-family="Rajdhani" font-weight="700" font-size="${aw*.04}" letter-spacing="3" fill="${titleCol}" opacity=".75">${t.tag}</text>`;
  title+='</g>';
  // mech
  const ms=Math.min(ah*(t.mechScale||.56)/140, aw*.62/110);
  const feet = top ? .97 : .72;
  const mx=x0+aw/2+(t.mechX||0)*aw, my=y0+ah*feet-136*ms;
  const m=mech({...t.mech,id,rim:t.acc,eye:t.eye||t.acc,fill:t.light?'#14243a':'#05070b'});
  const boost=`<g opacity=".9" filter="url(#glow${id})"><ellipse cx="-28" cy="40" rx="8" ry="16" fill="${t.acc}" opacity=".5"/><ellipse cx="28" cy="40" rx="8" ry="16" fill="${t.acc}" opacity=".5"/><ellipse cx="0" cy="142" rx="38" ry="6" fill="${t.acc}" opacity=".45"/></g>`;
  const mechG=`<g transform="translate(${mx} ${my}) rotate(${t.mechRot||0}) scale(${ms})">${boost}${m}</g>`;
  const fontCss=fonts?`<style>${fonts}</style>`:'';
  return `<svg xmlns="${NS}" viewBox="0 0 ${W} ${H}" width="${W}" height="${H}">${fontCss}
  <defs>
    <linearGradient id="bg${id}" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="${t.bg[0]}"/><stop offset="1" stop-color="${t.bg[1]}"/></linearGradient>
    <linearGradient id="floor${id}" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="${t.acc}" stop-opacity=".25"/><stop offset="1" stop-color="#000" stop-opacity=".8"/></linearGradient>
    <linearGradient id="beam${id}" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fff" stop-opacity=".9"/><stop offset="1" stop-color="${t.acc}" stop-opacity="0"/></linearGradient>
    <radialGradient id="rg${id}"><stop offset="0" stop-color="${t.acc}" stop-opacity=".7"/><stop offset="1" stop-color="${t.acc}" stop-opacity="0"/></radialGradient>
    <radialGradient id="planet${id}" cx=".5" cy=".15" r=".8"><stop offset="0" stop-color="${t.acc2||'#ff6a2f'}"/><stop offset=".5" stop-color="${t.planet||'#a2321a'}"/><stop offset="1" stop-color="#1a0604"/></radialGradient>
    <radialGradient id="vig${id}" cx=".5" cy=".45" r=".75"><stop offset=".55" stop-color="#000" stop-opacity="0"/><stop offset="1" stop-color="#000" stop-opacity="${t.light?.18:.65}"/></radialGradient>
    <linearGradient id="mshade${id}" x1="0" y1="0" x2="1" y2="0"><stop offset="0" stop-color="${t.light?'#fff':t.acc}" stop-opacity="${t.light?.25:.38}"/><stop offset=".32" stop-color="${t.acc}" stop-opacity="0"/><stop offset=".85" stop-color="#000" stop-opacity="0"/><stop offset="1" stop-color="#000" stop-opacity=".35"/></linearGradient>
    <filter id="glow${id}" x="-50%" y="-50%" width="200%" height="200%"><feGaussianBlur stdDeviation="3"/></filter>
    <filter id="grain${id}"><feTurbulence type="fractalNoise" baseFrequency=".9" numOctaves="2" seed="${t.seed||3}"/><feColorMatrix values="0 0 0 0 1  0 0 0 0 1  0 0 0 0 1  0 0 0 .09 0"/></filter>
    <clipPath id="clip${id}"><rect x="${x0}" y="${y0}" width="${aw}" height="${ah}"/></clipPath>
  </defs>
  <g clip-path="url(#clip${id})">
    <rect x="${x0}" y="${y0}" width="${aw}" height="${ah}" fill="url(#bg${id})"/>
    <g transform="translate(${x0} ${y0})">${scene(t,aw,ah,id)}</g>
    ${mechG}
    <rect x="${x0}" y="${y0}" width="${aw}" height="${ah}" fill="url(#vig${id})"/>
    ${title}
    <text x="${x0+aw-10}" y="${y0+ah-10}" text-anchor="end" font-family="Rajdhani" font-weight="600" font-size="9" letter-spacing="2" fill="${titleCol}" opacity=".5">PLACEHOLDER ART</text>
    <rect x="${x0}" y="${y0}" width="${aw}" height="${ah}" filter="url(#grain${id})" opacity=".8"/>
  </g>
  ${frame}
</svg>`;
}
window.NestCovers={coverSVG};
})();
