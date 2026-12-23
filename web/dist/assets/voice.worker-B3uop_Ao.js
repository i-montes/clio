(function(){let e=16e3,t=(e,n)=>n?t(n,e%n):e;var n=class{step;phases;half;kernels=[];kept;at;constructor(n){let r=t(n,e);this.step=n/r,this.phases=e/r;let i=Math.min(1,e/n)*.95;this.half=Math.ceil(12/i);for(let e=0;e<this.phases;e++){let t=Float32Array.from({length:2*this.half},(t,n)=>{let r=n-this.half+1-e/this.phases;return Math.cos(Math.PI*r/(2*this.half))**2*i*(r?Math.sin(Math.PI*i*r)/(Math.PI*i*r):1)});this.kernels.push(t)}this.kept=new Float32Array(this.half),this.at=this.half*this.phases}push(e){let t=new Float32Array(this.kept.length+e.length);t.set(this.kept),t.set(e,this.kept.length);let n=[],r=Math.floor(this.at/this.phases);for(;r+this.half<t.length;r=Math.floor(this.at/this.phases)){let e=this.kernels[this.at%this.phases]??/* @__PURE__ */ new Float32Array,i=0;for(let n=0;n<e.length;n++)i+=(e[n]??0)*(t[r-this.half+1+n]??0);n.push(i),this.at+=this.step}let i=Math.max(0,r-this.half);return this.kept=t.slice(i),this.at-=i*this.phases,Float32Array.from(n)}};let r=e=>Math.sqrt(e.reduce((e,t)=>e+t*t,0)/e.length);function i(t){let n=e/10,i=1/0,a=t.length;for(let o=Math.max(n,t.length-5*e);o+n<=t.length;o+=n/2){let e=r(t.subarray(o,o+n));e<i&&([i,a]=[e,o+n/2])}return a}var a=class{buf=/* @__PURE__ */ new Float32Array(4e5);len=0;seen=0;speaking=!1;loud=0;quiet=0;levels=[];push(e){let t=[];for(let n=0;n<e.length;n+=320){let r=e.subarray(n,n+320);for(this.buf.set(r,this.len),this.len+=r.length;this.len-this.seen>=320;){let e=this.frame(this.buf.subarray(this.seen,this.seen+=320));e&&t.push(e)}}return t}frame(e){let t=r(e);this.levels.push(t),this.levels.length>200&&this.levels.shift();let n=[...this.levels].sort((e,t)=>e-t)[Math.floor(this.levels.length/10)]??0;if(t>Math.max(.002,Math.min(.01,n)*3)?(this.loud++,this.quiet=0,this.speaking||=this.loud>=3):(this.quiet++,this.speaking||(this.loud=0)),!this.speaking)this.seen>5760&&this.drop(this.seen-4800-960);else{if(this.quiet>=35)return this.end(this.seen-11200+4800);if(this.seen>=384e3){let e=i(this.buf.subarray(0,this.seen)),t=this.buf.slice(0,e);return this.drop(e),t}}}drop(e){this.buf.copyWithin(0,e,this.len),this.len-=e,this.seen-=e}end(e){let t=this.loud>=6?this.buf.slice(0,e):void 0;return this.drop(e),this.speaking=!1,this.loud=this.quiet=0,t}open(){return this.speaking&&this.loud>=6?this.buf.slice(0,this.len):void 0}finish(){return this.speaking?this.end(this.len):void 0}};let o=0xffffffff,s=`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;
`,c=`
fn wbyte(i: u32) -> u32 { return (W[i >> 2u] >> ((i & 3u) * 8u)) & 255u; }
fn wf16(byteOff: u32) -> f32 { return unpack2x16float(W[byteOff >> 2u])[(byteOff >> 1u) & 1u]; }
fn wf32(word: u32) -> f32 { return bitcast<f32>(W[word]); }
`,l=GPUBufferUsage;async function u(e,t){let n={};return await Promise.all(Object.entries(t).map(async([t,r])=>{let i=e.createShaderModule({code:r,label:t}),a=(await i.getCompilationInfo()).messages.filter(e=>e.type===`error`);if(a.length)throw Error(`${t} WGSL: `+a.map(e=>`${e.lineNum}:${e.linePos} ${e.message}`).join(`; `));n[t]=await e.createComputePipelineAsync({layout:`auto`,compute:{module:i,entryPoint:`main`},label:t})})),n}function d(e){return e<=65535?[e]:[65535,Math.ceil(e/65535)]}function f(e){let t=[],n=e=>{e&&typeof e==`object`&&(`offset`in e&&`length`in e?t.push(e):Object.values(e).forEach(n))};return n(e),t}var p=class{static async create(e,t,n,r={}){let i=new this(e,t,r),a=n instanceof ArrayBuffer?new Uint8Array(n):n.buffer?new Uint8Array(n.buffer,n.byteOffset,n.byteLength):n;if(i._owned=[],i.dyn=e.createBuffer({size:16,usage:l.UNIFORM|l.COPY_DST,label:`dyn`}),i._owned.push(i.dyn),i.steps=[],await i._build(a),!i.b?.out)throw Error(`engine must put its output buffer at this.b.out`);return await i._finish(),i.read=e.createBuffer({size:i.maxSeqs*i.dim*4,usage:l.MAP_READ|l.COPY_DST,label:`readback`}),i._owned.push(i.read),await e.queue.onSubmittedWorkDone(),i}constructor(e,t,n){this.device=e,this.m=t,this.maxTokens=n.maxTokens??512,this.maxSeqs=n.maxSeqs??64,this.maxSeq=n.maxSeq??128,this.dim=768}buf(e,t,n=0){let r=this.device.createBuffer({size:Math.max(16,e*4),usage:l.STORAGE|l.COPY_SRC|n,label:t});return this._owned.push(r),r}upload(e,t){let n=new Uint8Array(e.buffer,e.byteOffset,e.byteLength),r=Math.max(16,Math.ceil(n.byteLength/4)*4),i=this.device.createBuffer({size:r,usage:l.STORAGE|l.COPY_DST,label:t}),a=n.byteLength===r?n:(()=>{let e=new Uint8Array(r);return e.set(n),e})();return this.device.queue.writeBuffer(i,0,a),this._owned.push(i),i}uploadWhole(e){let t=this.device,n=Math.ceil(e.byteLength/4)*4;if(n>t.limits.maxBufferSize)throw Error(`weights (${n} B) exceed this device's maxBufferSize`);this.W=this.upload(e,`weights`);let r=t.limits.maxStorageBufferBindingSize,i=t.limits.minStorageBufferOffsetAlignment;return(...e)=>{if(n<=r)return{base:0,res:this.W};let t=Math.min(...e.map(e=>e.offset)),a=Math.max(...e.map(e=>e.offset+e.length)),o=Math.floor(t/i)*i,s=Math.ceil((a-o)/4)*4;if(s>r)throw Error(`a dispatch needs ${s} B of weights in one binding, over the ${r} B limit`);return{base:o,res:{buffer:this.W,offset:o,size:s}}}}uploadPacked(e){let t=f(this.m),n=0;for(let e of t)e._src=e.offset,e.offset=n,n+=Math.ceil(e.length/4)*4;let r=new Uint8Array(Math.max(16,n));for(let n of t)r.set(e.subarray(n._src,n._src+n.length),n.offset);return this.W=this.upload(r,`weights`),r}step(e,t,n,r){if(!this.shaders?.[e])throw Error(`no shader named ${e}`);let i=this.device,a=e=>(e??[]).concat(Array(4-(e??[]).length).fill(0)),o=/* @__PURE__ */ new ArrayBuffer(48);new Uint32Array(o,0,8).set(a(t.a).concat(a(t.b))),new Float32Array(o,32,4).set(a(t.f));let s=i.createBuffer({size:48,usage:l.UNIFORM|l.COPY_DST,label:e});i.queue.writeBuffer(s,0,o),this._owned.push(s);let c=[{binding:0,resource:{buffer:s}},{binding:1,resource:{buffer:this.dyn}}].concat(n.map((e,t)=>({binding:t+2,resource:e.buffer?e:{buffer:e}})));this.steps.push({kind:e,entries:c,grid:r})}async _finish(){let e=[...new Set(this.steps.map(e=>e.kind))];this.pipes=await u(this.device,Object.fromEntries(e.map(e=>[e,this.shaders[e]])));for(let e of this.steps)e.bg=this.device.createBindGroup({layout:this.pipes[e.kind].getBindGroupLayout(0),entries:e.entries,label:e.kind}),delete e.entries}_record(e,t,n=1/0){let r=t.reduce((e,t)=>e+t.length,0),i=t.length;if(!i||r>this.maxTokens||i>this.maxSeqs)throw Error(`batch of ${i} sequences / ${r} tokens exceeds the engine's limits`);let a=new Uint32Array(r*4),o=new Uint32Array(i*4),s=0;t.forEach((e,t)=>{if(!e.length||e.length>this.maxSeq)throw Error(`sequence length ${e.length} not in 1..${this.maxSeq}`);o.set([s,e.length],t*4),e.forEach((e,n)=>a.set([e,n,t],(s+n)*4)),s+=e.length});let c=this.device.queue;c.writeBuffer(this.b.tok,0,a),c.writeBuffer(this.b.seqs,0,o),c.writeBuffer(this.dyn,0,new Uint32Array([r,i,0,0]));let l=e.beginComputePass(),u=[r,i];for(let e of this.steps.slice(0,n))l.setPipeline(this.pipes[e.kind]),l.setBindGroup(0,e.bg),l.dispatchWorkgroups(...e.grid(u));return l.end(),i}async embed(e){let t=this.device.createCommandEncoder(),n=this._record(t,e)*this.dim*4;t.copyBufferToBuffer(this.b.out,0,this.read,0,n),this.device.queue.submit([t.finish()]),await this.read.mapAsync(GPUMapMode.READ,0,n);let r=new Float32Array(this.read.getMappedRange(0,n).slice(0));return this.read.unmap(),r}async embedTo(e,t,n=0,r=`map`){let i=this.device.createCommandEncoder(),a=this._record(i,e);i.copyBufferToBuffer(this.b.out,0,t,n,a*this.dim*4),r===`map`&&i.copyBufferToBuffer(this.b.out,0,this.read,0,16),this.device.queue.submit([i.finish()]),r===`done`&&await this.device.queue.onSubmittedWorkDone(),r===`map`&&(await this.read.mapAsync(GPUMapMode.READ,0,16),this.read.unmap())}async probe(e,t,n,r){let i=this.device.createCommandEncoder();this._record(i,e,t);let a=this.device.createBuffer({size:r*4,usage:l.MAP_READ|l.COPY_DST});i.copyBufferToBuffer(this.b[n],0,a,0,r*4),this.device.queue.submit([i.finish()]),await a.mapAsync(GPUMapMode.READ);let o=new Float32Array(a.getMappedRange().slice(0));return a.destroy(),o}destroy(){for(let e of this._owned)e.destroy();this._owned=[]}};let m=`
fn gelu(x: f32) -> f32 {
  let a = abs(x) * 0.7071067811865476;
  let t = 1.0 / (1.0 + 0.3275911 * a);
  let y = 1.0 - (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t + 0.254829592) * t * exp(-a * a);
  return 0.5 * x * (1.0 + sign(x) * y);
}
`,h={q4:{bind:[],BK:32,kMul:256,setup:`let zrow = (nb + 1u) / 2u;`,body:`
    let sc = bitcast<f32>(W[p.a.y + n * nb + b]);
    let z = f32((wbyte(p.a.z * 4u + n * zrow + b / 2u) >> (4u * (b % 2u))) & 15u);
    var part = array<f32, 8>(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    for (var w = 0u; w < 4u; w++) {
      let word = W[p.a.x + n * (K / 8u) + b * 4u + w];
      let lo = vec4<f32>(f32(word & 15u), f32((word >> 4u) & 15u), f32((word >> 8u) & 15u), f32((word >> 12u) & 15u)) - z;
      let hi = vec4<f32>(f32((word >> 16u) & 15u), f32((word >> 20u) & 15u), f32((word >> 24u) & 15u), f32(word >> 28u)) - z;
      let k4 = b * 8u + w * 2u;
      for (var t = 0u; t < 8u; t++) {
        part[t] += dot(lo, X[rr[t] + k4]) + dot(hi, X[rr[t] + k4 + 1u]);
      }
    }
    for (var t = 0u; t < 8u; t++) { acc[t] += sc * part[t]; }`,col:`1.0`},i8:{bind:[`Wt`],BK:4,kMul:32,setup:``,body:`
    let wv = i8x4(Wt[p.a.x + n * K4 + b]);
    for (var t = 0u; t < 8u; t++) { acc[t] += dot(wv, X[rr[t] + b]); }`,col:`bitcast<f32>(W[p.a.y + n])`},f32:{bind:[],BK:4,kMul:32,setup:``,body:`
    let o = p.a.x + n * K + b * 4u;
    let wv = vec4<f32>(bitcast<f32>(W[o]), bitcast<f32>(W[o + 1u]), bitcast<f32>(W[o + 2u]), bitcast<f32>(W[o + 3u]));
    for (var t = 0u; t < 8u; t++) { acc[t] += dot(wv, X[rr[t] + b]); }`,col:`1.0`}};function g(e){let t=h[e],n=[`W`,...t.bind],r=n.map((e,t)=>`@group(0) @binding(${2+t}) var<storage, read> ${e}: array<u32>;`).join(`
`),i=2+n.length;return`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

${r}
@group(0) @binding(${i}) var<storage, read> X: array<vec4<f32>>;
@group(0) @binding(${i+1}) var<storage, read_write> Y: array<f32>;
var<workgroup> red: array<f32, 2048>;
${c}
${m}
fn i8x4(w: u32) -> vec4<f32> {
  return vec4<f32>(f32(bitcast<i32>(w << 24u) >> 24u), f32(bitcast<i32>(w << 16u) >> 24u),
                   f32(bitcast<i32>(w << 8u) >> 24u), f32(bitcast<i32>(w) >> 24u));
}
@compute @workgroup_size(256)
fn main(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) l: u32) {
  let N = p.a.w; let K = p.b.x; let K4 = K / 4u;
  let rows = dn.n[p.b.y];
  let nl = l % 32u; let ks = l / 32u;
  let n = wid.x * 32u + nl;
  let r0 = wid.y * 8u;
  let nb = K / ${t.BK}u; let bps = nb / 8u;
  ${t.setup}
  var rr: array<u32, 8>;
  for (var t = 0u; t < 8u; t++) { rr[t] = min(r0 + t, rows - 1u) * K4; }
  var acc = array<f32, 8>(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
  for (var b = ks * bps; b < (ks + 1u) * bps; b++) {${t.body}
  }
  for (var t = 0u; t < 8u; t++) { red[(ks * 8u + t) * 32u + nl] = acc[t]; }
  workgroupBarrier();
  let t = l / 32u;
  let r = r0 + t;
  if (r >= rows) { return; }
  var s = 0.0;
  for (var j = 0u; j < 8u; j++) { s += red[(j * 8u + t) * 32u + nl]; }
  s = s * ${t.col} * p.f.x;
  if (p.b.z != ${o}u) { s += bitcast<f32>(W[p.b.z + n]); }
  if ((p.b.w & 1u) != 0u) { s = gelu(s); }
  if ((p.b.w & 2u) != 0u) { Y[r * N + n] += s; } else { Y[r * N + n] = s; }
}`}function _(e,t,n,r){let i=t/64;return`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read> W: array<u32>;
@group(0) @binding(3) var<storage, read> x: array<f32>;
@group(0) @binding(4) var<storage, read_write> y: array<f32>;
var<workgroup> red: array<f32, 64>;
const D = ${t}u;
const PER = ${i}u;
@compute @workgroup_size(64)
fn main(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) l: u32) {
  let r = wid.x + wid.y * 65535u;
  if (r >= dn.n[p.b.x] * p.b.y) { return; }
  let base = r * D;
  var v: array<f32, ${i}>;
  var s = 0.0;
  for (var i = 0u; i < PER; i++) {
    var a = x[base + l + 64u * i];
    ${n===1?`a += y[base + l + 64u * i];`:``}
    v[i] = a;
    ${e===`rms`?`s += a * a;`:`s += a;`}
  }
  red[l] = s;
  workgroupBarrier();
  for (var k = 32u; k > 0u; k >>= 1u) { if (l < k) { red[l] += red[l + k]; } workgroupBarrier(); }
  ${e===`rms`?`
  let inv = 1.0 / sqrt(red[0] / f32(D) + p.f.x);`:`
  let mu = red[0] / f32(D);
  workgroupBarrier();
  var q = 0.0;
  for (var i = 0u; i < PER; i++) { v[i] -= mu; q += v[i] * v[i]; }
  red[l] = q;
  workgroupBarrier();
  for (var k = 32u; k > 0u; k >>= 1u) { if (l < k) { red[l] += red[l + k]; } workgroupBarrier(); }
  let inv = 1.0 / sqrt(red[0] / f32(D) + p.f.x);`}
  for (var i = 0u; i < PER; i++) {
    let j = l + 64u * i;
    var o = v[i] * inv * bitcast<f32>(W[p.a.x + j]);
    ${r?`o += bitcast<f32>(W[p.a.y + j]);`:``}
    ${n===2?`y[base + j] = (y[base + j] + o) * p.f.y;`:`y[base + j] = o;`}
  }
}`}let v={matmul_q4:g(`q4`),matmul_i8:g(`i8`),matmul_f32:g(`f32`),pool:`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read> seqs: array<vec4<u32>>;
@group(0) @binding(3) var<storage, read> x: array<f32>;
@group(0) @binding(4) var<storage, read_write> y: array<f32>;
@compute @workgroup_size(256)
fn main(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) l: u32) {
  let b = wid.x;
  if (b >= dn.n.y) { return; }
  let H = p.a.x; let sq = seqs[b];
  for (var j = l; j < H; j += 256u) {
    var s = 0.0;
    for (var t = 0u; t < sq.y; t++) { s += x[(sq.x + t) * H + j]; }
    y[b * H + j] = s / f32(sq.y);
  }
}`,l2:`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read> x: array<f32>;
@group(0) @binding(3) var<storage, read_write> y: array<f32>;
var<workgroup> red: array<f32, 256>;
@compute @workgroup_size(256)
fn main(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) i: u32) {
  let b = wid.x;
  if (b >= dn.n.y) { return; }
  let D = p.a.x;
  var s = 0.0;
  for (var j = i; j < D; j += 256u) { let a = x[b * D + j]; s += a * a; }
  red[i] = s;
  workgroupBarrier();
  for (var k = 128u; k > 0u; k >>= 1u) { if (i < k) { red[i] += red[i + k]; } workgroupBarrier(); }
  let inv = 1.0 / max(sqrt(red[0]), 1e-12);
  for (var j = i; j < D; j += 256u) { y[b * D + j] = x[b * D + j] * inv; }
}`};function y(e,t,n){return e.shaders[t]??=n(),t}function b(e){return e<=65535?[e]:[65535,Math.ceil(e/65535)]}function x(e,t,n,r,i,{rowsSel:a=0,alpha:s=1,bias:c=o,gelu:l=!1,accumulate:u=!1,Wt:d}={}){let f=h[t.fmt];if(!f)throw Error(`unknown weight format ${t.fmt}`);if(t.N%32||t.K%f.kMul)throw Error(`matmul ${t.fmt}: N ${t.N} must be a multiple of 32 and K ${t.K} of ${f.kMul}`);let p=t.offs.concat([0,0,0]).slice(0,3),m=t.fmt===`i8`?[n,d,r,i]:[n,r,i];e.step(`matmul_${t.fmt}`,{a:[...p,t.N],b:[t.K,a,c,!!l|(u?2:0)],f:[s]},m,e=>[t.N/32,Math.ceil(e[a]/8)])}function ee(e,t,n,r,i,a,{D:s,eps:c,bOff:l=o,mode:u=0,scalar:d=1,rowsSel:f=0,mult:p=1}){if(s>1024||s%64)throw Error(`norm: D ${s} must be a multiple of 64 up to 1024`);let m=l!==o,h=y(e,`norm_${t}_${s}_${u}${m?`_b`:``}`,()=>_(t,s,u,m));e.step(h,{a:[r,m?l:0],b:[f,p],f:[c,d]},[n,i,a],e=>b(e[f]*p))}let S=e=>`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read> tok: array<vec4<u32>>;
@group(0) @binding(3) var<storage, read> seqs: array<vec4<u32>>;
@group(0) @binding(4) var<storage, read> Q: array<f32>;
@group(0) @binding(5) var<storage, read> Kv: array<vec4<f32>>;
@group(0) @binding(6) var<storage, read> V: array<f32>;
@group(0) @binding(7) var<storage, read_write> O: array<f32>;
var<workgroup> qs: array<vec4<f32>, ${e/4}>;
var<workgroup> pr: array<f32, 1024>;
var<workgroup> red: array<f32, 128>;
@compute @workgroup_size(128)
fn main(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) i: u32) {
  let t = wid.x; let h = wid.y;
  if (t >= dn.n.x) { return; }
  let nh = p.a.x; let hd = ${e}u; let hd4 = ${e/4}u;
  let st = 3u * nh * hd; let ko = nh * hd; let vo = 2u * nh * hd;
  let tk = tok[t];
  let sq = seqs[tk.z];
  let start = sq.x; let len = sq.y; let pi = tk.y;
  var lo = 0u; var hi = len;
  if (p.b.x != 0u) {
    let w2 = p.b.x / 2u;
    lo = select(0u, pi - w2, pi > w2);
    hi = min(len, pi + w2 + 1u);
  }
  let n = hi - lo;
  let qb = t * st + h * hd;
  if (i < hd4) { qs[i] = vec4<f32>(Q[qb + 4u * i], Q[qb + 4u * i + 1u], Q[qb + 4u * i + 2u], Q[qb + 4u * i + 3u]); }
  workgroupBarrier();
  var mx = -3.0e38;
  for (var j = i; j < n; j += 128u) {
    let kb = ((start + lo + j) * st + ko + h * hd) / 4u;
    var d = 0.0;
    for (var c = 0u; c < hd4; c++) { d += dot(qs[c], Kv[kb + c]); }
    let s = d * p.f.x;
    pr[j] = s;
    mx = max(mx, s);
  }
  red[i] = mx;
  workgroupBarrier();
  for (var s = 64u; s > 0u; s >>= 1u) { if (i < s) { red[i] = max(red[i], red[i + s]); } workgroupBarrier(); }
  let M = red[0];
  workgroupBarrier();
  var sum = 0.0;
  for (var j = i; j < n; j += 128u) { let e = exp(pr[j] - M); pr[j] = e; sum += e; }
  red[i] = sum;
  workgroupBarrier();
  for (var s = 64u; s > 0u; s >>= 1u) { if (i < s) { red[i] += red[i + s]; } workgroupBarrier(); }
  let inv = 1.0 / red[0];
  if (i < hd) {
    var a = 0.0;
    for (var j = 0u; j < n; j++) { a += pr[j] * V[(start + lo + j) * st + vo + h * hd + i]; }
    O[(t * nh + h) * hd + i] = a * inv;
  }
}`;function te(e,t,n,{nh:r,hd:i,window:a=0}){if(i%4||i>128)throw Error(`attentionLong: head dim ${i}`);let o=y(e,`attnlong_${i}`,()=>S(i));e.step(o,{a:[r],b:[a],f:[1/Math.sqrt(i)]},[e.b.tok,e.b.seqs,t,t,t,n],e=>[e[0],r])}v.gather=s+`
@group(0) @binding(2) var<storage, read> idx: array<u32>;
@group(0) @binding(3) var<storage, read> X: array<f32>;
@group(0) @binding(4) var<storage, read_write> Y: array<f32>;
@compute @workgroup_size(64)
fn main(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) l: u32) {
  let r = wid.x; let H = p.a.x;
  if (r >= p.a.y || dn.n.x == 0u) { return; }  // dn read so the auto layout keeps binding 1
  let src = idx[r];
  for (var j = l; j < H; j += 64u) { Y[r * H + j] = X[src * H + j]; }
}`;function ne(e,t,n){let r=t/2,i=e.length,a=new Float32Array(2*i*n*r);return e.forEach((e,o)=>{for(let s=0;s<r;s++){let c=Math.fround(1/Math.fround(e**+Math.fround(2*s/t)));for(let e=0;e<n;e++){let t=Math.fround(e*c);a[(o*n+e)*r+s]=Math.cos(t),a[i*n*r+(o*n+e)*r+s]=Math.sin(t)}}}),a}let C={gelu:`gelu(x)`,gelu_tanh:`0.5 * x * (1.0 + tanh(clamp(0.7978845608028654 * (x + 0.044715 * x * x * x), -15.0, 15.0)))`,silu:`x / (1.0 + exp(-x))`},w=(e,t,n)=>`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

${n?`@group(0) @binding(2) var<storage, read_write> A: array<f32>;
@group(0) @binding(3) var<storage, read> B: array<f32>;`:`@group(0) @binding(2) var<storage, read> A: array<f32>;
@group(0) @binding(3) var<storage, read> B: array<f32>;
@group(0) @binding(4) var<storage, read_write> Y: array<f32>;`}
${e===`gelu`?m:``}
const I = ${t}u;
@compute @workgroup_size(256)
fn main(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) l: u32) {
  let idx = (wid.x + wid.y * 65535u) * 256u + l;
  if (idx >= dn.n[p.b.x] * p.b.y * I) { return; }
  let r = idx / I; let j = idx % I;
  let x = A[r * p.a.x + p.a.y + j];
  ${n?`A`:`Y`}[idx] = ${C[e]} * B[r * p.a.z + p.a.w + j];
}`;function re(e,t,n,r,{I:i,act:a=`gelu`,sa:o,oa:s=0,sb:c,ob:l=0,rowsSel:u=0,mult:d=1}){if(!C[a])throw Error(`gated: activation ${a}`);let f=r===t;if(f&&((o??i)!==i||s))throw Error(`gated in place: A's rows must be [rows, I] from offset 0`);let p=y(e,`gated_${a}_${i}${f?`_ip`:``}`,()=>w(a,i,f));e.step(p,{a:[o??i,s,c??i,l],b:[u,d]},f?[t,n]:[t,n,r],e=>b(Math.ceil(e[u]*d*i/256)))}Object.assign(v,{moe_route:`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read> W: array<u32>;
@group(0) @binding(3) var<storage, read> x: array<f32>;
@group(0) @binding(4) var<storage, read_write> cnt: array<atomic<u32>>;
@group(0) @binding(5) var<storage, read_write> list: array<u32>;
@group(0) @binding(6) var<storage, read_write> gw: array<f32>;
${c}
var<workgroup> red: array<f32, 512>;
@compute @workgroup_size(64)
fn main(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) l: u32) {
  let t = wid.x + wid.y * 65535u;
  if (t >= dn.n.x) { return; }
  let H = p.a.x; let E = p.a.z;
  var part = array<f32, 8>(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
  for (var j = l; j < H; j += 64u) {
    let a = x[t * H + j];
    for (var e = 0u; e < E; e++) { part[e] += a * wf32(p.a.y + e * H + j); }
  }
  for (var e = 0u; e < 8u; e++) { red[e * 64u + l] = part[e]; }
  workgroupBarrier();
  for (var k = 32u; k > 0u; k >>= 1u) {
    if (l < k) { for (var e = 0u; e < 8u; e++) { red[e * 64u + l] += red[e * 64u + l + k]; } }
    workgroupBarrier();
  }
  if (l != 0u) { return; }
  var mx = -3.0e38;
  for (var e = 0u; e < E; e++) { mx = max(mx, red[e * 64u]); }
  var pr = array<f32, 8>(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
  var z = 0.0;
  for (var e = 0u; e < E; e++) { pr[e] = exp(red[e * 64u] - mx); z += pr[e]; }
  var i0 = 0u;
  for (var e = 1u; e < E; e++) { if (pr[e] > pr[i0]) { i0 = e; } }
  var i1 = select(0u, 1u, i0 == 0u);
  for (var e = 0u; e < E; e++) { if (e != i0 && pr[e] > pr[i1]) { i1 = e; } }
  let w0 = pr[i0] / z; let w1 = pr[i1] / z;
  let n = w0 + w1 + 1e-9;
  gw[2u * t] = w0 / n; gw[2u * t + 1u] = w1 / n;
  list[i0 * p.a.w + atomicAdd(&cnt[i0], 1u)] = 2u * t;
  list[i1 * p.a.w + atomicAdd(&cnt[i1], 1u)] = 2u * t + 1u;
}`,moe_zero:`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read_write> cnt: array<u32>;
@compute @workgroup_size(8)
fn main(@builtin(local_invocation_index) l: u32) { cnt[l] = p.a.x * dn.n.w; }`,moe_gmm:`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read> W: array<u32>;
@group(0) @binding(3) var<storage, read> cnt: array<u32>;
@group(0) @binding(4) var<storage, read> list: array<u32>;
@group(0) @binding(5) var<storage, read> X: array<vec4<f32>>;
@group(0) @binding(6) var<storage, read_write> Y: array<f32>;
var<workgroup> red: array<f32, 2048>;
var<workgroup> wrows: u32;
@compute @workgroup_size(256)
fn main(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) l: u32) {
  let e = wid.z;
  if (dn.n.x == 0u) { return; }
  if (l == 0u) { wrows = cnt[e]; }
  let rows = workgroupUniformLoad(&wrows);
  let r0 = wid.y * 8u;
  if (r0 >= rows) { return; }
  let N = p.a.y; let K = p.a.z; let K4 = K / 4u;
  let nl = l % 32u; let ks = l / 32u;
  let n = wid.x * 32u + nl;
  let wb = p.a.x + e * N * K + n * K;
  let bps = K4 / 8u;
  var rr: array<u32, 8>;
  var slot: array<u32, 8>;
  for (var t = 0u; t < 8u; t++) {
    let s = list[e * p.a.w + min(r0 + t, rows - 1u)];
    slot[t] = s;
    rr[t] = select(s, s / 2u, p.b.x == 1u) * K4;
  }
  var acc = array<f32, 8>(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
  for (var b = ks * bps; b < (ks + 1u) * bps; b++) {
    let o = wb + b * 4u;
    let wv = vec4<f32>(bitcast<f32>(W[o]), bitcast<f32>(W[o + 1u]), bitcast<f32>(W[o + 2u]), bitcast<f32>(W[o + 3u]));
    for (var t = 0u; t < 8u; t++) { acc[t] += dot(wv, X[rr[t] + b]); }
  }
  for (var t = 0u; t < 8u; t++) { red[(ks * 8u + t) * 32u + nl] = acc[t]; }
  workgroupBarrier();
  let t = l / 32u;
  if (r0 + t >= rows) { return; }
  var s = 0.0;
  for (var j = 0u; j < 8u; j++) { s += red[(j * 8u + t) * 32u + nl]; }
  Y[slot[t] * N + n] = s;
}`,moe_combine:`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read> od: array<f32>;
@group(0) @binding(3) var<storage, read> gw: array<f32>;
@group(0) @binding(4) var<storage, read_write> x: array<f32>;
@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
  let H = p.a.x;
  let idx = gid.x + gid.y * 65535u * 256u;
  if (idx >= dn.n.x * H) { return; }
  let t = idx / H; let j = idx % H;
  x[idx] += gw[2u * t] * od[(2u * t) * H + j] + gw[2u * t + 1u] * od[(2u * t + 1u) * H + j];
}`,matmul_tiled:`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read> W: array<f32>;
@group(0) @binding(3) var<storage, read> cnt: array<u32>;
@group(0) @binding(4) var<storage, read> list: array<u32>;
@group(0) @binding(5) var<storage, read> X: array<f32>;
@group(0) @binding(6) var<storage, read_write> Y: array<f32>;
var<workgroup> xs: array<f32, 1024>;
var<workgroup> ws: array<f32, 1024>;
var<workgroup> wrows: u32;
@compute @workgroup_size(256)
fn main(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) l: u32) {
  let e = wid.z; let mode = p.b.x;
  if (l == 0u) { wrows = select(cnt[e], dn.n.x, mode == 0u); }
  let rows = workgroupUniformLoad(&wrows);
  let r0 = wid.y * 64u;
  if (r0 >= rows) { return; }
  let N = p.a.y; let K = p.a.z; let n0 = wid.x * 64u;
  let wb = p.a.x + e * N * K;
  let tx = l % 16u; let ty = l / 16u;
  // the 4 tile rows this thread loads (r = l / 4 for loading; 4 k values each)
  let lr = l / 4u; let lk = (l % 4u) * 4u;
  var inRow = 0u; var valid = r0 + lr < rows;
  if (valid) {
    if (mode == 0u) { inRow = r0 + lr; }
    else { let s = list[e * p.a.w + r0 + lr]; inRow = select(s, s / 2u, mode == 1u); }
  }
  var acc: array<vec4<f32>, 4>;
  for (var i = 0u; i < 4u; i++) { acc[i] = vec4<f32>(0.0); }
  for (var k0 = 0u; k0 < K; k0 += 16u) {
    for (var i = 0u; i < 4u; i++) {
      xs[lr * 16u + lk + i] = select(0.0, X[inRow * K + k0 + lk + i], valid);
      ws[lr * 16u + lk + i] = W[wb + (n0 + lr) * K + k0 + lk + i];
    }
    workgroupBarrier();
    for (var k = 0u; k < 16u; k++) {
      let w = vec4<f32>(ws[(tx * 4u) * 16u + k], ws[(tx * 4u + 1u) * 16u + k], ws[(tx * 4u + 2u) * 16u + k], ws[(tx * 4u + 3u) * 16u + k]);
      for (var i = 0u; i < 4u; i++) { acc[i] += xs[(ty * 4u + i) * 16u + k] * w; }
    }
    workgroupBarrier();
  }
  for (var i = 0u; i < 4u; i++) {
    let r = r0 + ty * 4u + i;
    if (r >= rows) { break; }
    var o = r;
    if (mode != 0u) { o = list[e * p.a.w + r]; }
    for (var c = 0u; c < 4u; c++) {
      let idx = o * N + n0 + tx * 4u + c;
      if (p.b.y == 1u) { Y[idx] += acc[i][c]; } else { Y[idx] = acc[i][c]; }
    }
  }
}`});let T=`
fn i8x4(w: u32) -> vec4<f32> {
  return vec4<f32>(f32(bitcast<i32>(w << 24u) >> 24u), f32(bitcast<i32>(w << 16u) >> 24u),
                   f32(bitcast<i32>(w << 8u) >> 24u), f32(bitcast<i32>(w) >> 24u));
}`,E=`
fn silu(x: f32) -> f32 { return x / (1.0 + exp(-x)); }
fn silu4(x: vec4<f32>) -> vec4<f32> { return x / (vec4<f32>(1.0) + exp(-x)); }`,ie=e=>`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read> W: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read> M: array<f32>;
@group(0) @binding(4) var<storage, read_write> Y: array<vec4<f32>>;
${E}
@compute @workgroup_size(${e/4})
fn main(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) c4: u32) {
  let row = wid.x + wid.y * 65535u;
  if (row >= dn.n.z) { return; }
  let L = i32(dn.n.y);
  let T1 = (L - 1) / 2 + 1;
  let t2 = i32(row / 32u); let f2 = i32(row % 32u);
  var m: array<f32, 49>;
  for (var a = 0; a < 7; a++) {
    for (var b = 0; b < 7; b++) {
      let tm = 4 * t2 - 3 + a; let fm = 4 * f2 - 3 + b;
      var v = 0.0;
      if (tm >= 0 && tm < L && fm >= 0 && fm < 128) { v = M[u32(tm) * 128u + u32(fm)]; }
      m[a * 7 + b] = v;
    }
  }
  var acc = W[p.a.w + c4];
  for (var i = 0; i < 3; i++) {
    for (var j = 0; j < 3; j++) {
      let t1 = 2 * t2 - 1 + i; let f1 = 2 * f2 - 1 + j;
      if (t1 < 0 || t1 >= T1 || f1 < 0 || f1 >= 64) { continue; }
      var s = W[p.a.y + c4];
      for (var a = 0; a < 3; a++) {
        for (var b = 0; b < 3; b++) {
          s += W[p.a.x + u32(a * 3 + b) * ${e/4}u + c4] * m[(2 * i + a) * 7 + 2 * j + b];
        }
      }
      acc += W[p.a.z + u32(i * 3 + j) * ${e/4}u + c4] * silu4(s);
    }
  }
  Y[row * ${e/4}u + c4] = acc;
}`,D=e=>`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read> W: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read> X: array<vec4<f32>>;
@group(0) @binding(4) var<storage, read_write> Y: array<vec4<f32>>;
${E}
@compute @workgroup_size(${e/4})
fn main(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) c4: u32) {
  let row = wid.x + wid.y * 65535u;
  if (row >= dn.n.w) { return; }
  let T2 = i32(dn.n.z / 32u);
  let t3 = i32(row / 16u); let f3 = i32(row % 16u);
  var acc = W[p.a.y + c4];
  for (var i = 0; i < 3; i++) {
    for (var j = 0; j < 3; j++) {
      let t2 = 2 * t3 - 1 + i; let f2 = 2 * f3 - 1 + j;
      if (t2 < 0 || t2 >= T2 || f2 < 0 || f2 >= 32) { continue; }
      acc += W[p.a.x + u32(i * 3 + j) * ${e/4}u + c4] * silu4(X[u32(t2 * 32 + f2) * ${e/4}u + c4]);
    }
  }
  Y[row * ${e/4}u + c4] = acc;
}`,ae=e=>`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read> X: array<f32>;
@group(0) @binding(3) var<storage, read_write> Y: array<f32>;
${E}
@compute @workgroup_size(256)
fn main(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) l: u32) {
  let idx = (wid.x + wid.y * 65535u) * 256u + l;
  if (idx >= dn.n.x * ${e*16}u + p.a.x) { return; }
  let t = idx / ${e*16}u; let r = idx % ${e*16}u;
  Y[idx] = silu(X[(t * 16u + r % 16u) * ${e}u + r / 16u]);
}`,oe=(e,t,n)=>`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read> W: array<u32>;
@group(0) @binding(3) var<storage, read> rope: array<f32>;
@group(0) @binding(4) var<storage, read_write> x: array<f32>;
const HD = ${t}u; const HALF = ${t/2}u; const NH = ${e}u;
@compute @workgroup_size(${2*e})
fn main(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) l: u32) {
  let t = wid.x + wid.y * 65535u;
  if (t >= dn.n.x) { return; }
  let part = l / NH; let h = l % NH;
  let base = t * (3u * NH * HD) + part * NH * HD + h * HD;
  let wo = select(p.a.x, p.a.y, part == 1u);
  var s = 0.0;
  for (var d = 0u; d < HD; d++) { let v = x[base + d]; s += v * v; }
  let inv = inverseSqrt(s / f32(HD) + p.f.x);
  let tb = t * HALF; let so = ${n}u * HALF;
  for (var d = 0u; d < HALF; d++) {
    let a = x[base + d] * inv * bitcast<f32>(W[wo + d]);
    let b = x[base + d + HALF] * inv * bitcast<f32>(W[wo + d + HALF]);
    let c = rope[tb + d]; let sn = rope[so + tb + d];
    x[base + d] = a * c - b * sn;
    x[base + d + HALF] = b * c + a * sn;
  }
}`,se=e=>`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read> X: array<f32>;
@group(0) @binding(3) var<storage, read_write> Y: array<f32>;
@compute @workgroup_size(256)
fn main(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) l: u32) {
  let idx = (wid.x + wid.y * 65535u) * 256u + l;
  if (idx >= dn.n.x * ${e}u + p.a.x) { return; }
  let t = idx / ${e}u; let c = idx % ${e}u;
  Y[idx] = X[t * ${2*e}u + c] / (1.0 + exp(-X[t * ${2*e}u + ${e}u + c]));
}`,ce=(e,t)=>`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read> W: array<u32>;
@group(0) @binding(3) var<storage, read> X: array<f32>;
@group(0) @binding(4) var<storage, read_write> Y: array<f32>;
${E}
@compute @workgroup_size(256)
fn main(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) l: u32) {
  let idx = (wid.x + wid.y * 65535u) * 256u + l;
  let T = i32(dn.n.x);
  if (idx >= dn.n.x * ${e}u) { return; }
  let t = i32(idx / ${e}u); let c = idx % ${e}u;
  var s = bitcast<f32>(W[p.a.y + c]);
  for (var j = 0; j < ${t}; j++) {
    let tt = t + j - ${(t-1)/2};
    if (tt >= 0 && tt < T) { s += bitcast<f32>(W[p.a.x + c * ${t}u + u32(j)]) * X[u32(tt) * ${e}u + c]; }
  }
  Y[idx] = silu(s);
}`,le=(e,t)=>`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read> W: array<u32>;
@group(0) @binding(3) var<storage, read_write> x: array<f32>;
@compute @workgroup_size(${e})
fn main(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) h: u32) {
  let t = wid.x + wid.y * 65535u;
  if (t >= dn.n.x) { return; }
  let base = t * p.a.y + h * ${t}u;
  var s = 0.0;
  for (var d = 0u; d < ${t}u; d++) { let v = x[base + d]; s += v * v; }
  let inv = inverseSqrt(s / ${t}.0 + p.f.x);
  for (var d = 0u; d < ${t}u; d++) { x[base + d] = x[base + d] * inv * bitcast<f32>(W[p.a.x + d]); }
}`,O=`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read> W: array<u32>;
@group(0) @binding(3) var<storage, read> Wt: array<u32>;
@group(0) @binding(4) var<storage, read> st: array<u32>;
@group(0) @binding(5) var<storage, read_write> Y: array<vec4<f32>>;
${T}
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) g: vec3<u32>) {
  if (g.x >= p.a.y * dn.n.x) { return; }
  let tok = st[1];
  Y[g.x] = i8x4(Wt[tok * p.a.y + g.x]) * bitcast<f32>(W[p.a.x + tok]);
}`,k=`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read> W: array<u32>;
@group(0) @binding(3) var<storage, read> Wt: array<u32>;
@group(0) @binding(4) var<storage, read> X: array<vec4<f32>>;
@group(0) @binding(5) var<storage, read_write> Y: array<f32>;
${T}
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) g: vec3<u32>) {
  let n = g.x;
  if (n >= p.a.w * dn.n.x) { return; }
  let K4 = p.b.x; let wo = p.a.x + n * K4;
  var acc = vec4<f32>(0.0);
  for (var b = 0u; b < K4; b++) { acc += i8x4(Wt[wo + b]) * X[b]; }
  var y = (acc.x + acc.y + acc.z + acc.w) * bitcast<f32>(W[p.a.y + n]) * p.f.x;
  if (p.a.z != ${o}u) { y += bitcast<f32>(W[p.a.z + n]); }
  if (p.b.y != 0u) { Y[n] += y; } else { Y[n] = y; }
}`,A=`
fn nibLo(w: u32) -> vec4<f32> { return vec4<f32>(bitcast<vec4<i32>>(vec4<u32>(w) << vec4<u32>(28u, 24u, 20u, 16u)) >> vec4<u32>(28u)); }
fn nibHi(w: u32) -> vec4<f32> { return vec4<f32>(bitcast<vec4<i32>>(vec4<u32>(w) << vec4<u32>(12u, 8u, 4u, 0u)) >> vec4<u32>(28u)); }`,ue=e=>`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read> W: array<u32>;
@group(0) @binding(3) var<storage, read> Wt: array<u32>;
@group(0) @binding(4) var<storage, read> X: array<vec4<f32>>;
@group(0) @binding(5) var<storage, read_write> Y: array<f32>;
var<workgroup> red: array<f32, 2048>;
${A}
@compute @workgroup_size(256)
fn main(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) l: u32) {
  let N = p.a.w; let K = p.b.x; let K4 = K / 4u;
  let rows = dn.n[p.b.y];
  let nl = l % 32u; let ks = l / 32u;
  let n = wid.x * 32u + nl;
  let r0 = wid.y * 8u;
  let bps = K / 256u;
  let wo = p.a.x + n * (K / 8u); let so = p.a.y + n * p.a.z;
  var rr: array<u32, 8>;
  for (var t = 0u; t < 8u; t++) { rr[t] = min(r0 + t, rows - 1u) * K4; }
  var acc = array<f32, 8>(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
  for (var b = ks * bps; b < (ks + 1u) * bps; b++) {
    var part = array<f32, 8>(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    for (var w = 0u; w < 4u; w++) {
      let word = Wt[wo + b * 4u + w];
      let lo = nibLo(word); let hi = nibHi(word);
      let k4 = b * 8u + w * 2u;
      for (var t = 0u; t < 8u; t++) { part[t] += dot(lo, X[rr[t] + k4]) + dot(hi, X[rr[t] + k4 + 1u]); }
    }
    let sc = bitcast<f32>(W[so + b / ${e/32}u]);
    for (var t = 0u; t < 8u; t++) { acc[t] += sc * part[t]; }
  }
  for (var t = 0u; t < 8u; t++) { red[(ks * 8u + t) * 32u + nl] = acc[t]; }
  workgroupBarrier();
  let t = l / 32u;
  let r = r0 + t;
  if (r >= rows) { return; }
  var s = 0.0;
  for (var j = 0u; j < 8u; j++) { s += red[(j * 8u + t) * 32u + nl]; }
  s = s * p.f.x;
  if (p.b.z != ${o}u) { s += bitcast<f32>(W[p.b.z + n]); }
  if ((p.b.w & 2u) != 0u) { Y[r * N + n] += s; } else { Y[r * N + n] = s; }
}`,j=`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read> W: array<u32>;
@group(0) @binding(3) var<storage, read> Wt: array<u32>;
@group(0) @binding(4) var<storage, read> X: array<vec4<f32>>;
@group(0) @binding(5) var<storage, read_write> Y: array<f32>;
${A}
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) g: vec3<u32>) {
  let n = g.x;
  if (n >= p.a.w * dn.n.x) { return; }
  let K8 = p.b.x; let wo = p.a.x + n * K8; let so = p.a.y + n * p.b.z;
  var y = 0.0;
  for (var gi = 0u; gi < p.b.z; gi++) {
    var acc = vec4<f32>(0.0);
    let end = min((gi + 1u) * p.b.w, K8);
    for (var b = gi * p.b.w; b < end; b++) {
      let word = Wt[wo + b];
      acc += nibLo(word) * X[2u * b] + nibHi(word) * X[2u * b + 1u];
    }
    y += (acc.x + acc.y + acc.z + acc.w) * bitcast<f32>(W[so + gi]);
  }
  if (p.a.z != ${o}u) { y += bitcast<f32>(W[p.a.z + n]); }
  if (p.b.y != 0u) { Y[n] += y; } else { Y[n] = y; }
}`,de=(e,t,n,r)=>`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read> W: array<u32>;
@group(0) @binding(3) var<storage, read> rope: array<f32>;
@group(0) @binding(4) var<storage, read> st: array<u32>;
@group(0) @binding(5) var<storage, read> X: array<f32>;
@group(0) @binding(6) var<storage, read_write> Q: array<f32>;
@group(0) @binding(7) var<storage, read_write> KC: array<f32>;
@group(0) @binding(8) var<storage, read_write> VC: array<f32>;
const HD = ${n}u; const HALF = ${n/2}u; const NH = ${e}u; const NKV = ${t}u;
@compute @workgroup_size(${e+2*t})
fn main(@builtin(local_invocation_index) l: u32) {
  let pos = st[0] * dn.n.x;
  let row = pos * NKV * HD;
  if (l >= NH + NKV) {
    let h = l - NH - NKV;
    for (var d = 0u; d < HD; d++) { VC[row + h * HD + d] = X[(NH + NKV + h) * HD + d]; }
    return;
  }
  let isK = l >= NH;
  let h = select(l, l - NH, isK);
  let src = l * HD;
  let wo = select(p.a.x, p.a.y, isK);
  var s = 0.0;
  for (var d = 0u; d < HD; d++) { let v = X[src + d]; s += v * v; }
  let inv = inverseSqrt(s / f32(HD) + p.f.x);
  let tb = pos * HALF; let so = ${r}u * HALF;
  for (var d = 0u; d < HALF; d++) {
    let a = X[src + d] * inv * bitcast<f32>(W[wo + d]);
    let b = X[src + d + HALF] * inv * bitcast<f32>(W[wo + d + HALF]);
    let c = rope[tb + d]; let sn = rope[so + tb + d];
    let ra = a * c - b * sn; let rb = b * c + a * sn;
    if (isK) { KC[row + h * HD + d] = ra; KC[row + h * HD + d + HALF] = rb; }
    else { Q[h * HD + d] = ra; Q[h * HD + d + HALF] = rb; }
  }
}`,fe=(e,t)=>`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read> W: array<u32>;
@group(0) @binding(3) var<storage, read> st: array<u32>;
@group(0) @binding(4) var<storage, read> Q: array<vec4<f32>>;
@group(0) @binding(5) var<storage, read> KK: array<vec4<f32>>;
@group(0) @binding(6) var<storage, read> V: array<f32>;
@group(0) @binding(7) var<storage, read_write> O: array<f32>;
var<workgroup> qs: array<vec4<f32>, ${e/4}>;
var<workgroup> pr: array<f32, 1024>;
var<workgroup> red: array<f32, 128>;
const HD = ${e}u; const HD4 = ${e/4}u;
@compute @workgroup_size(128)
fn main(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) i: u32) {
  let h = wid.x; let kvh = h / p.a.w;
  ${t?`let n = min(dn.n.y + st[3], 1024u);`:`let n = min(st[0] * dn.n.x + 1u, 1024u);`}
  if (i < HD4) { qs[i] = Q[h * HD4 + i]; }
  workgroupBarrier();
  ${t?`
  var sq = 0.0;
  if (i < HD4) { sq = dot(qs[i], qs[i]); }
  red[i] = sq;
  workgroupBarrier();
  for (var s = 64u; s > 0u; s >>= 1u) { if (i < s) { red[i] += red[i + s]; } workgroupBarrier(); }
  let qinv = inverseSqrt(red[0] / f32(HD) + p.f.y);
  workgroupBarrier();
  if (i < HD4) {
    let o = p.b.x + 4u * i;
    qs[i] = qs[i] * qinv * vec4<f32>(bitcast<f32>(W[o]), bitcast<f32>(W[o + 1u]), bitcast<f32>(W[o + 2u]), bitcast<f32>(W[o + 3u]));
  }
  workgroupBarrier();`:`let unused = W[0];`}
  var mx = -3.0e38;
  for (var j = i; j < n; j += 128u) {
    let kb = (j * p.a.x + p.a.y + kvh * HD) / 4u;
    var d = 0.0;
    for (var c = 0u; c < HD4; c++) { d += dot(qs[c], KK[kb + c]); }
    let s = d * p.f.x;
    pr[j] = s;
    mx = max(mx, s);
  }
  red[i] = mx;
  workgroupBarrier();
  for (var s = 64u; s > 0u; s >>= 1u) { if (i < s) { red[i] = max(red[i], red[i + s]); } workgroupBarrier(); }
  let M = red[0];
  workgroupBarrier();
  var sum = 0.0;
  for (var j = i; j < n; j += 128u) { let e = exp(pr[j] - M); pr[j] = e; sum += e; }
  red[i] = sum;
  workgroupBarrier();
  for (var s = 64u; s > 0u; s >>= 1u) { if (i < s) { red[i] += red[i + s]; } workgroupBarrier(); }
  let inv = 1.0 / red[0];
  var a = 0.0;
  for (var j = 0u; j < n; j++) { a += pr[j] * V[j * p.a.x + p.a.z + kvh * HD + i]; }
  O[h * HD + i] = a * inv;
}`,pe={lse:`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read> X: array<f32>;
@group(0) @binding(3) var<storage, read_write> Y: array<f32>;
var<workgroup> red: array<f32, 256>;
@compute @workgroup_size(256)
fn main(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) l: u32) {
  let t = wid.x + wid.y * 65535u;
  if (t >= dn.n.x) { return; }
  let n = p.a.x; let base = t * p.a.y;
  var mx = -3.0e38;
  for (var j = l; j < n; j += 256u) { mx = max(mx, X[base + j]); }
  red[l] = mx;
  workgroupBarrier();
  for (var k = 128u; k > 0u; k >>= 1u) { if (l < k) { red[l] = max(red[l], red[l + k]); } workgroupBarrier(); }
  let M = red[0];
  workgroupBarrier();
  var s = 0.0;
  for (var j = l; j < n; j += 256u) { s += exp(X[base + j] - M); }
  red[l] = s;
  workgroupBarrier();
  for (var k = 128u; k > 0u; k >>= 1u) { if (l < k) { red[l] += red[l + k]; } workgroupBarrier(); }
  if (l == 0u) { Y[t] = M + log(red[0]); }
}`,ctc_gather:`
struct P { a: vec4<u32>, b: vec4<u32>, f: vec4<f32> };
struct Dyn { n: vec4<u32> };            // x: tokens in the batch, y: sequences
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<uniform> dn: Dyn;

@group(0) @binding(2) var<storage, read> X: array<f32>;
@group(0) @binding(3) var<storage, read> lse: array<f32>;
@group(0) @binding(4) var<storage, read> cls: array<u32>;
@group(0) @binding(5) var<storage, read_write> Y: array<f32>;
@compute @workgroup_size(256)
fn main(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) l: u32) {
  let idx = (wid.x + wid.y * 65535u) * 256u + l;
  let C = dn.n.y;
  if (idx >= dn.n.x * C) { return; }
  let t = idx / C;
  Y[idx] = X[t * p.a.y + cls[idx % C]] - lse[t];
}`,embed:O,gemv:k,gemv_g4:j,argmax:s+`
@group(0) @binding(2) var<storage, read> X: array<f32>;
@group(0) @binding(3) var<storage, read> prm: array<u32>;
@group(0) @binding(4) var<storage, read_write> st: array<u32>;
@group(0) @binding(5) var<storage, read_write> hist: array<u32>;
var<workgroup> rv: array<f32, 256>;
var<workgroup> ri: array<u32, 256>;
@compute @workgroup_size(256)
fn main(@builtin(local_invocation_index) l: u32) {
  let n = p.a.x * dn.n.x;
  var bv = -3.0e38; var bi = 0u;
  for (var j = l; j < n; j += 256u) { let v = X[j]; if (v > bv) { bv = v; bi = j; } }
  rv[l] = bv; ri[l] = bi;
  workgroupBarrier();
  for (var k = 128u; k > 0u; k >>= 1u) {
    if (l < k) {
      let v2 = rv[l + k]; let i2 = ri[l + k];
      if (v2 > rv[l] || (v2 == rv[l] && i2 < ri[l])) { rv[l] = v2; ri[l] = i2; }
    }
    workgroupBarrier();
  }
  if (l == 0u) {
    let np = st[0] + 1u;
    var tok = ri[0];
    if (np < st[2]) { tok = prm[np]; }
    st[0] = np; st[1] = tok; hist[np] = tok;
  }
}`,advance:s+`
@group(0) @binding(2) var<storage, read> prm: array<u32>;
@group(0) @binding(3) var<storage, read_write> st: array<u32>;
@group(0) @binding(4) var<storage, read_write> hist: array<u32>;
@compute @workgroup_size(1)
fn main() {
  let np = st[0] + dn.n.x + p.a.x;
  let tok = prm[np];
  st[0] = np; st[1] = tok; hist[np] = tok;
}`},M=GPUBufferUsage;function me(e){let t=new Float32Array(e.length);for(let n=0;n<e.length;n++){let r=e[n],i=r&32768?-1:1,a=r>>10&31,o=r&1023;t[n]=a===0?i*o*5.960464477539063e-8:a===31?o?NaN:i*(1/0):i*(1+o/1024)*2**(a-15)}return t}var N=class{constructor(){this.f=[],this.fn=0,this.c=[],this.cn=0}addF(e){let t=this.fn;return this.f.push([t,e]),this.fn+=Math.ceil(e.length/4)*4,t}addC(e){if(e.length%4)throw Error(`matrix codes must fill whole words`);let t=this.cn;return this.c.push([t,e]),this.cn+=e.length/4,t}finish(e,t){let n=new Float32Array(Math.max(4,this.fn));for(let[e,t]of this.f)n.set(t,e);let r={P:e.upload(n,t+`.p`)};if(e.weightBytes.f32+=n.byteLength,this.cn){let n=new Uint8Array(this.cn*4);for(let[e,t]of this.c)n.set(t,e*4);r.Wt=e.upload(n,t+`.q`),e.weightBytes.codes+=n.byteLength}return r}};async function P(e,t=4){let n=e.slice(e.lastIndexOf(`/`)+1);for(let r=1;;r++)try{let t=await fetch(e);if(!t.ok)throw Object.assign(/* @__PURE__ */ Error(n+`: HTTP `+t.status),{status:t.status});return new Uint8Array(await t.arrayBuffer())}catch(e){if(r>=t||e.status&&e.status<500)throw Error(`${n}: ${e.message} (attempt ${r})`);await new Promise(e=>setTimeout(e,1e3*2**r))}}async function F(e,t,n){let r=async e=>new Uint8Array(await new Response(new Blob([e]).stream().pipeThrough(new DecompressionStream(`gzip`))).arrayBuffer());if(t.shards){let i=t.shards.reduce((e,t)=>e+t.bytes,0),a=new Uint8Array(i),o=0;for(let s of t.shards){let t=await P(e+s.file);if(t.length!==s.bytes&&t[0]===31&&t[1]===139&&(t=await r(t)),t.length!==s.bytes)throw Error(`${s.file}: ${t.length} bytes, expected ${s.bytes}`);a.set(t,o),o+=t.length,n&&n(o,i)}return a.buffer}let i=await fetch(e+(t.weights_file||`weights.bin`));if(!i.ok)throw Error(`weights: HTTP `+i.status);let a=t.weights_bytes||+i.headers.get(`content-length`)||0;if(!n||!i.body||!a)return i.arrayBuffer();let o=new Uint8Array(a),s=0;for(let e=i.body.getReader();;){let{done:t,value:r}=await e.read();if(t)break;o.set(r,s),s+=r.length,n(s,a)}return o.buffer}var I=class e extends p{static async load(t,n,r={}){let i=JSON.parse(new TextDecoder().decode(await P(n+`manifest.json`)));if(i.format!==`cohere-transcribe-pack/1`)throw Error(`not a cohere-transcribe-pack/1 manifest`);return e.fromBytes(t,i,await F(n,i,r.onProgress),r)}static fromBytes(t,n,r,i={}){return e.create(t,n,r,i)}constructor(e,t,n){super(e,t,{maxSeqs:1,maxSeq:1024,...n}),this.opts=n,this.dims=t.dims,this.gen=t.generation,this.dim=t.dims.vocab;let r=t.features;if(this.maxMel=Math.floor((n.maxSeconds??r.max_audio_clip_s)*r.sampling_rate/r.hop_length),this.maxT=Math.ceil(this.maxMel/8),this.maxT>1024)throw Error(`clips over 1024 encoder frames (81 s) are not supported`);this.burst=16,this.cap=this.gen.max_length+this.burst,this.T=0,this.ph={},this.weightBytes={codes:0,f32:0}}async _build(e){let t=this.device,n=this.m,r=this.dims,i=n.weights,a=r.enc_d,s=r.enc_heads,c=a/s,l=r.enc_ff,u=r.sub_channels,f=r.enc_kernel,p=r.dec_d,m=r.dec_heads,h=r.dec_kv_heads,g=r.dec_head_dim,_=r.dec_ff,y=r.vocab,b=this.maxT,S=Math.ceil(this.maxMel/4);if(m*g!==p||g!==128)throw Error(`decoder head dim must be 128 and fill the hidden size`);this.shaders={...v,...pe};let C=(e,t)=>(this.shaders[e]??=t(),e),w=t=>{let n=e.slice(t.offset,t.offset+t.length);if(t.dtype===`float16`)return me(new Uint16Array(n.buffer));if(t.dtype===`float32`)return new Float32Array(n.buffer);throw Error(`unexpected dtype `+t.dtype)},T=(t,r,i=1)=>{let a=0,s=r[0].K,c=[],l=[],u=[],d=r[0].fmt??`i8`,f=r[0].group??0;if(d===`nib4`&&(f%32||s%256))throw Error(`4-bit matrices need groups of a multiple of 32 and K a multiple of 256 (G ${f}, K ${s})`);for(let t of r){if(!t.q||d!==`i8`&&d!==`nib4`||d===`i8`&&t.group)throw Error(`this engine reads int8 matrices with one scale per row and 4-bit matrices with group scales (scheme ${n.scheme})`);if((t.fmt??`i8`)!==d||(t.group??0)!==f)throw Error(`fused matrices need one format`);if(t.K!==s)throw Error(`fused matrices need one K`);let r=t.rows??t.N;u.push(e.subarray(t.q.offset,t.q.offset+t.q.length)),c.push(w(t.s)),l.push(t.b?w(t.b):null),a+=r}let p=(e,t)=>{let n=new Float32Array(t),r=0;for(let t of e)t&&n.set(t,r),r+=t?t.length:0;return n},m=d===`nib4`?Math.ceil(s/f):1,h=[0,t.addF(p(c,a*m)),m],g=o;if(l.some(Boolean)){let e=new Float32Array(a),n=0;if(r.forEach((t,r)=>{l[r]&&e.set(l[r],n),n+=t.rows??t.N}),i!==1)for(let t=0;t<a;t++)e[t]*=i;g=t.addF(e)}return h[0]=u.map(e=>t.addC(e))[0],{fmt:d===`nib4`?`g4`:`i8`,offs:h,N:a,K:s,bias:g,G:f,ng:m}},E=(e,t)=>e.addF(w(t)),O=(e,t)=>{let n=w(t),[r,i]=t.dims,a=new Float32Array(r*i);for(let e=0;e<r;e++)for(let t=0;t<i;t++)a[t*r+e]=n[e*i+t];return e.addF(a)/4},k=this.b={},A=(e,t,n=M.COPY_DST)=>k[t]=this.buf(e,t,n);this.dynDec=t.createBuffer({size:16,usage:M.UNIFORM|M.COPY_DST,label:`dyn.dec`}),this._owned.push(this.dynDec);let j=(e,t,n)=>{let r=this.steps.length,i=this.dyn;return this.dyn=t,n(),this.dyn=i,this.ph[e]=[r,this.steps.length]},P=(e,t,n,r,i={})=>{if(t.fmt!==`g4`)return x(this,t,e.P,n,r,{Wt:e.Wt,bias:t.bias,...i});if(t.N%32)throw Error(`matmul g4: N must be a multiple of 32`);this.step(C(`mm_g4_`+t.G,()=>ue(t.G)),{a:[t.offs[0],t.offs[1],t.ng,t.N],b:[t.K,0,t.bias,i.accumulate?2:0],f:[i.alpha??1]},[e.P,e.Wt,n,r],e=>[t.N/32,Math.ceil(e[0]/8)])},F=(e,t,n,r,i,a)=>ee(this,`rms`,e.P,t,n,r,{D:i,eps:a}),I=e=>t=>d(Math.ceil(e(t)/256));A(this.maxMel*r.n_mels,`mel`),A(S*32*u,`s1`),A(S*32*u,`s2`),A(b*16*u,`s3`),A(b*16*u,`s4`),A(b*16*u,`s5`),A(b*a,`x`),A(b*a,`xn`),A(b*2*l,`gu`),A(b*l,`h`),A(b*3*a,`qkv`),A(b*a,`att`),A(b*2*a,`c1`),A(b*a,`g`),A(b*a,`dw`),A(b*a,`enc`),A(b*p,`mem`),k.out=k.enc;let L=new Uint32Array(b*4);for(let e=0;e<b;e++)L[4*e+1]=e;k.tok=this.upload(L,`tok`),A(4,`seqs`);let he=this.upload(ne([r.enc_theta],c,b),`rope.enc`);{let e=new N,t=i.sub,n=O(e,t.c0.w),r=E(e,t.c0.b)/4,a=O(e,t.dw1.w),o=E(e,t.dw1.b)/4,s=E(e,t.pw1.w),c=E(e,t.pw1.b),l=O(e,t.dw2.w),f=E(e,t.dw2.b)/4,p=E(e,t.pw2.w),m=E(e,t.pw2.b),h=T(e,[t.out]),g=e.finish(this,`sub`);j(`sub`,this.dyn,()=>{this.step(C(`sub01`,()=>ie(u)),{a:[n,r,a,o]},[g.P,k.mel,k.s1],e=>d(e[2])),x(this,{fmt:`f32`,offs:[s],N:u,K:u},g.P,k.s1,k.s2,{rowsSel:2,bias:c}),this.step(C(`dw2`,()=>D(u)),{a:[l,f]},[g.P,k.s2,k.s3],e=>d(e[3])),x(this,{fmt:`f32`,offs:[p],N:u,K:u},g.P,k.s3,k.s4,{rowsSel:3,bias:m}),this.step(C(`subout`,()=>ae(u)),{},[k.s4,k.s5],I(e=>e[0]*u*16)),P(g,h,k.s5,k.x)})}let ge=this.opts.timestamps!==!1&&!!i.ctc;if(this.ph.enc=i.enc.map((e,t)=>{let n=new N,i=E(n,e.n_ff1),o=E(n,e.n_att),u=E(n,e.n_conv),p=E(n,e.n_ff2),m=E(n,e.qn),h=E(n,e.kn),g=E(n,e.dw.w32),_=E(n,e.dw.b32),v=T(n,[e.ff1_gate,e.ff1_up]),y=T(n,[e.ff1_down],.5),x=T(n,[e.q,e.k,e.v]),ee=T(n,[e.o]),S=T(n,[e.pw1]),ne=T(n,[e.pw2]),w=T(n,[e.ff2_gate,e.ff2_up]),ie=T(n,[e.ff2_down],.5),D=n.finish(this,`enc`+t),ae=(e,t,n)=>{F(D,e,k.x,k.xn,a,r.enc_eps),P(D,t,k.xn,k.gu),re(this,k.gu,k.gu,k.h,{I:l,act:`silu`,sa:2*l,sb:2*l,ob:l}),P(D,n,k.h,k.x,{accumulate:!0,alpha:.5})};return j(`enc`+t,this.dyn,()=>{ae(i,v,y),F(D,o,k.x,k.xn,a,r.enc_eps),P(D,x,k.xn,k.qkv),this.step(C(`qkrope`,()=>oe(s,c,b)),{a:[m,h],f:[r.enc_eps]},[D.P,he,k.qkv],e=>d(e[0])),te(this,k.qkv,k.att,{nh:s,hd:c}),P(D,ee,k.att,k.x,{accumulate:!0}),F(D,u,k.x,k.xn,a,r.enc_eps),P(D,S,k.xn,k.c1),this.step(C(`glu`,()=>se(a)),{},[k.c1,k.g],I(e=>e[0]*a)),this.step(C(`dwconv`,()=>ce(a,f)),{a:[g,_]},[D.P,k.g,k.dw],I(e=>e[0]*a)),P(D,ne,k.dw,k.x,{accumulate:!0}),ae(p,w,ie)})}),ge){let e=new N,t=T(e,[i.ctc]),n=e.finish(this,`ctc`);this.ctcN=t.N,A(b*t.N,`ctc`),A(b,`lse`),A(1024,`cls`),A(b*1024,`ctcout`,M.COPY_DST),j(`ctc`,this.dyn,()=>{P(n,t,k.x,k.ctc),this.step(`lse`,{a:[i.ctc.N,t.N]},[k.ctc,k.lse],e=>d(e[0]))}),j(`gather`,this.dyn,()=>{this.step(`ctc_gather`,{a:[0,t.N]},[k.ctc,k.lse,k.cls,k.ctcout],I(e=>e[0]*e[1]))})}let R=new N,_e=R.addF(w(i.tab.s)),z=E(R,i.dec_norm);if(!i.tab.q||i.tab.group||(i.tab.fmt??`i8`)!==`i8`)throw Error(`the token table must be int8 with one scale per row`);let ve=R.addC(e.subarray(i.tab.q.offset,i.tab.q.offset+i.tab.q.length)),B=R.finish(this,`table`),V=i.dec.map((e,t)=>{let n=new N,r={kc:this.buf(this.cap*h*g,`d${t}.kc`),vc:this.buf(this.cap*h*g,`d${t}.vc`),xkv:this.buf(b*2*p,`d${t}.xkv`)};for(let t of[`n1`,`n2`,`n3`,`sqn`,`skn`,`cqn`,`ckn`])r[t]=E(n,e[t]);return r.sqkv=T(n,[e.sq,e.sk,e.sv]),r.so=T(n,[e.so]),r.cq=T(n,[e.cq]),r.ckv=T(n,[e.ck,e.cv]),r.co=T(n,[e.co]),r.gu=T(n,[e.gate,e.up]),r.down=T(n,[e.down]),r.G=n.finish(this,`dec`+t),r});{let e=new N,t=E(e,i.out_norm),n=T(e,[i.proj]),o=e.finish(this,`proj`);j(`tail`,this.dyn,()=>{F(o,t,k.x,k.enc,a,r.enc_eps),P(o,n,k.enc,k.mem);for(let e of V)P(e.G,e.ckv,k.mem,e.xkv),this.step(C(`headnorm`,()=>le(m,g)),{a:[e.ckn,2*p],f:[r.dec_eps]},[e.G.P,e.xkv],e=>d(e[0]))})}A(4,`st`),A(16,`prm`),A(this.cap+4,`hist`),A(p,`dx`),A(p,`dn`),A(p+2*h*g,`dqkv`),A(p,`dq`),A(p,`da`),A(2*_,`dgu`),A(_,`dh`),A(y,`logits`);let ye=this.upload(ne([r.dec_theta],g,this.cap),`rope.dec`),H=1/Math.sqrt(g),U=(e,t,n,r,i=!1)=>t.fmt===`g4`?this.step(`gemv_g4`,{a:[t.offs[0],t.offs[1],t.bias,t.N],b:[t.K/8,+!!i,t.ng,t.G/8]},[e.P,e.Wt,n,r],()=>[Math.ceil(t.N/64)]):this.step(`gemv`,{a:[t.offs[0],t.offs[1],t.bias,t.N],b:[t.K/4,+!!i],f:[1]},[e.P,e.Wt,n,r],()=>[Math.ceil(t.N/64)]);j(`body`,this.dynDec,()=>{this.step(`embed`,{a:[_e,p/4]},[B.P,B.Wt,k.st,k.dx],()=>[Math.ceil(p/4/64)]);for(let e of V)F(e.G,e.n1,k.dx,k.dn,p,r.dec_eps),U(e.G,e.sqkv,k.dn,k.dqkv),this.step(C(`decprep`,()=>de(m,h,g,this.cap)),{a:[e.sqn,e.skn],f:[r.dec_eps]},[e.G.P,ye,k.st,k.dqkv,k.dq,e.kc,e.vc],()=>[1]),this.step(C(`attn_self`,()=>fe(g,!1)),{a:[h*g,0,0,m/h],f:[H,r.dec_eps]},[e.G.P,k.st,k.dq,e.kc,e.vc,k.da],()=>[m]),U(e.G,e.so,k.da,k.dx,!0),F(e.G,e.n2,k.dx,k.dn,p,r.dec_eps),U(e.G,e.cq,k.dn,k.dq),this.step(C(`attn_cross`,()=>fe(g,!0)),{a:[2*p,0,p,1],b:[e.cqn],f:[H,r.dec_eps]},[e.G.P,k.st,k.dq,e.xkv,e.xkv,k.da],()=>[m]),U(e.G,e.co,k.da,k.dx,!0),F(e.G,e.n3,k.dx,k.dn,p,r.dec_eps),U(e.G,e.gu,k.dn,k.dgu),re(this,k.dgu,k.dgu,k.dh,{I:_,act:`silu`,sa:2*_,sb:2*_,ob:_}),U(e.G,e.down,k.dh,k.dx,!0)}),j(`head`,this.dynDec,()=>{F(B,z,k.dx,k.dn,p,r.dec_eps),U(B,{offs:[ve,_e],bias:o,N:y,K:p},k.dn,k.logits),this.step(`argmax`,{a:[y]},[k.logits,k.prm,k.st,k.hist],()=>[1])}),j(`advance`,this.dynDec,()=>{this.step(`advance`,{},[k.prm,k.st,k.hist],()=>[1])}),this.readHist=t.createBuffer({size:(this.cap+4)*4,usage:M.MAP_READ|M.COPY_DST,label:`hist.read`}),this._owned.push(this.readHist),this.gpuBytes=this._owned.reduce((e,t)=>e+t.size,0)}_run(e,t,n){for(let r=t[0];r<t[1];r++){let t=this.steps[r];e.setPipeline(this.pipes[t.kind]),e.setBindGroup(0,t.bg),e.dispatchWorkgroups(...t.grid(n))}}_submit(e,t){let n=this.device.createCommandEncoder(),r=n.beginComputePass();for(let n of e)this._run(r,n,t);r.end(),this.device.queue.submit([n.finish()])}frames(e){return Math.ceil(e/8)}async encode(e,t={}){let n=e.frames,r=this.device.queue;if(n<2||n>this.maxMel)throw Error(`clip of ${n} spectrogram frames is outside 2..${this.maxMel}`);let i=(n-1>>1>>1)+1,a=(i-1>>1)+1,o=[a,n,i*32,a*16];return this.T=a,this.L=n,r.writeBuffer(this.b.mel,0,e.data,0,n*this.dims.n_mels),r.writeBuffer(this.b.seqs,0,new Uint32Array([0,a,0,0])),r.writeBuffer(this.dyn,0,new Uint32Array(o)),r.writeBuffer(this.dynDec,0,new Uint32Array([1,a,0,0])),this._submit([this.ph.sub],o),this.ph.enc.forEach((e,t)=>this._submit(t===this.dims.ctc_layer&&this.ph.ctc?[e,this.ph.ctc]:[e],o)),this._submit([this.ph.tail],o),t.wait!==!1&&await r.onSubmittedWorkDone(),a}prompt(e=`auto`,t=`verbatim`){let n=this.gen,r=!e||e===`auto`?n.unklang:n.languages[e];if(r===void 0)throw Error(`unsupported language `+e);if(n.modes[t]===void 0)throw Error(`unsupported mode `+t);return[n.start,...n.prefix,n.modes[t],r]}async decode(e,t={}){let n=this.device.queue,r=this.b,i=e.length,a=Math.min(t.maxLength??this.gen.max_length,this.gen.max_length),o=t.onLogits?1:Math.max(1,Math.min(t.burst??4,this.burst));if(i>16||i>=a)throw Error(`prompt too long`);let s=/* @__PURE__ */ new Uint32Array(16);s.set(e),n.writeBuffer(r.prm,0,s),n.writeBuffer(r.st,0,new Uint32Array([0,e[0],i,0]));let c=[1,this.T,0,0],l=[],u=0;for(;;){let e=this.device.createCommandEncoder(),s=e.beginComputePass(),d=0;for(;d<o&&u<=a-2;)this._run(s,this.ph.body,c),u<i-1?this._run(s,this.ph.advance,c):(this._run(s,this.ph.head,c),d++),u++;s.end();let f=(u+1)*4;e.copyBufferToBuffer(r.hist,0,this.readHist,0,f),t.onLogits&&e.copyBufferToBuffer(r.logits,0,this.read,0,this.dims.vocab*4),n.submit([e.finish()]),await this.readHist.mapAsync(GPUMapMode.READ,0,f);let p=new Uint32Array(this.readHist.getMappedRange(0,f).slice(0));this.readHist.unmap(),t.onLogits&&(await this.read.mapAsync(GPUMapMode.READ),t.onLogits(new Float32Array(this.read.getMappedRange().slice(0)),l.length),this.read.unmap());for(let e=u+1-d;e<=u;e++){if(p[e]===this.gen.eos)return{ids:l,eos:!0};l.push(p[e])}if(t.onTokens&&t.onTokens(l),u>a-2)return{ids:l,eos:!1}}}async ctcLogProbs(e){if(!this.ph.gather)throw Error(`this engine was built without the CTC head (timestamps: false)`);let t=e.length,n=this.T,r=this.device.queue;if(t<1||t>1024)throw Error(`1 to 1024 classes`);r.writeBuffer(this.b.cls,0,new Uint32Array(e)),r.writeBuffer(this.dyn,0,new Uint32Array([n,t,0,0])),this._submit([this.ph.gather],[n,t]);let i=await this.probe(`ctcout`,n*t);return r.writeBuffer(this.dyn,0,new Uint32Array([n,this.L,0,0])),i}async probe(e,t){let n=this.device.createBuffer({size:t*4,usage:M.MAP_READ|M.COPY_DST}),r=this.device.createCommandEncoder();r.copyBufferToBuffer(this.b[e],0,n,0,t*4),this.device.queue.submit([r.finish()]),await n.mapAsync(GPUMapMode.READ);let i=new Float32Array(n.getMappedRange().slice(0));return n.unmap(),n.destroy(),i}};let L=16e3,he=Math.fround(.97),ge=2**-24,R=e=>e>=1e3?15+Math.log(e/1e3)*(27/Math.log(6.4)):3*e/200,_e=e=>e>=15?1e3*Math.exp(Math.log(6.4)/27*(e-15)):200*e/3,z=null,ve=null;function B(){if(z)return z;let e=/* @__PURE__ */ new Float64Array(32896),t=/* @__PURE__ */ new Int32Array(256),n=R(0),r=R(L/2),i=/* @__PURE__ */ new Float64Array(130);for(let e=0;e<i.length;e++)i[e]=_e(n+(r-n)*e/129);for(let n=0;n<128;n++){let r=i[n],a=i[n+1],o=i[n+2],s=2/(o-r),c=257,l=0;for(let t=0;t<257;t++){let i=L/2*t/256,u=Math.fround(Math.max(0,Math.min((i-r)/(a-r),(o-i)/(o-a)))),d=Math.fround(u*s);e[n*257+t]=d,d!==0&&(c=Math.min(c,t),l=t+1)}t[2*n]=Math.min(c,l),t[2*n+1]=l}return z=e,ve=t,e}let V=/* @__PURE__ */ new Uint16Array(512),ye=/* @__PURE__ */ new Float64Array(256),H=/* @__PURE__ */ new Float64Array(256);for(let e=0;e<512;e++){let t=0;for(let n=0;n<9;n++)t|=(e>>n&1)<<8-n;V[e]=t}for(let e=0;e<256;e++)ye[e]=Math.cos(2*Math.PI*e/512),H[e]=-Math.sin(2*Math.PI*e/512);function U(e,t){for(let n=0;n<512;n++){let r=V[n];if(r>n){let i=e[n];e[n]=e[r],e[r]=i,i=t[n],t[n]=t[r],t[r]=i}}for(let n=2;n<=512;n<<=1){let r=n>>1,i=512/n;for(let a=0;a<512;a+=n)for(let n=0,o=0;n<r;n++,o+=i){let i=ye[o],s=H[o],c=a+n,l=c+r,u=e[l]*i-t[l]*s,d=e[l]*s+t[l]*i;e[l]=e[c]-u,t[l]=t[c]-d,e[c]+=u,t[c]+=d}}}let be=/* @__PURE__ */ new Float64Array(400);for(let e=0;e<400;e++)be[e]=.5-.5*Math.cos(2*Math.PI*e/399);function xe(e){let t=e.length,n=Math.floor(t/160);if(n<2)return{data:new Float32Array(n*128),frames:n};let r=B(),i=ve,a=new Float32Array(t+512+160);a[256]=e[0];for(let n=1;n<t;n++)a[256+n]=e[n]-Math.fround(he*e[n-1]);let o=/* @__PURE__ */ new Float64Array(512),s=/* @__PURE__ */ new Float64Array(512),c=/* @__PURE__ */ new Float64Array(257),l=/* @__PURE__ */ new Float64Array(257),u=new Float64Array(n*128),d=/* @__PURE__ */ new Float64Array(128),f=(e,t)=>{let n=t*128;for(let t=0;t<128;t++){let a=0,o=t*257;for(let n=i[2*t],s=i[2*t+1];n<s;n++)a+=r[o+n]*e[n];let s=Math.log(a+ge);u[n+t]=s,d[t]+=s}};for(let e=0;e<n;e+=2){let t=e+1<n,r=e*160+56,i=r+160;o.fill(0),s.fill(0);for(let e=0;e<400;e++)o[56+e]=a[r+e]*be[e],t&&(s[56+e]=a[i+e]*be[e]);U(o,s);for(let e=0;e<257;e++){let n=512-e&511,r=o[e],i=s[e],a=o[n],u=-s[n],d=(r+a)/2,f=(i+u)/2;if(c[e]=d*d+f*f,t){let t=(i-u)/2,n=(a-r)/2;l[e]=t*t+n*n}}f(c,e),t&&f(l,e+1)}let p=new Float32Array(n*128);for(let e=0;e<128;e++){let t=d[e]/n,r=0;for(let i=0;i<n;i++){let n=u[i*128+e]-t;r+=n*n}let i=1/(Math.sqrt(r/(n-1))+1e-5);for(let r=0;r<n;r++)p[r*128+e]=(u[r*128+e]-t)*i}return{data:p,frames:n}}var Se=class{constructor(e){let t=typeof atob==`function`?atob(e):Buffer.from(e,`base64`).toString(`binary`),n=new Uint8Array(t.length);for(let e=0;e<t.length;e++)n[e]=t.charCodeAt(e);let r=new DataView(n.buffer),i=r.getUint32(0,!0);this.trie=new Uint32Array(i/4);for(let e=0;e<this.trie.length;e++)this.trie[e]=r.getUint32(4+4*e,!0);this.blob=n.subarray(4+i),this.enc=new TextEncoder,this.dec=new TextDecoder,this.seg=typeof Intl<`u`&&Intl.Segmenter?new Intl.Segmenter(void 0,{granularity:`grapheme`}):null,this.cache=/* @__PURE__ */ new Map}transform(e){let t=this.cache.get(e);if(t!==void 0)return t;let n=this.enc.encode(e),r=this.trie,i=0,a=r[0],o=null;i^=a>>>10<<((a&512)>>>6)>>>0;for(let e=0;e<n.length;e++){let t=n[e];if(t===0||(i^=t,a=r[i],(a&0x800000ff)>>>0!==t))break;if(i^=a>>>10<<((a&512)>>>6)>>>0,a>>>8&1){let e=r[i]&0x7fffffff,t=e;for(;t<this.blob.length&&this.blob[t]!==0;)t++;o=this.dec.decode(this.blob.subarray(e,t));break}}return this.cache.size<4096&&this.cache.set(e,o),o}normalize(e){let t=``,n=this.seg?Array.from(this.seg.segment(e),e=>e.segment):Array.from(e);for(let e of n){if(this.enc.encode(e).length<6){let n=this.transform(e);if(n!==null){t+=n;continue}}for(let n of e){let e=this.transform(n);t+=e===null?n:e}}return t}};function Ce(e){let t=e.replace(/\\x\{([0-9A-Fa-f]+)\}/g,`\\u{$1}`);try{return new RegExp(t,`gv`)}catch{return new RegExp(t.replace(/\[\[((?:\\.|[^\]])*)\]&&\[\^((?:\\.|[^\]])*)\]\]/g,`(?:(?![$2])[$1])`),`gu`)}}function we(e,t){if(!e)return e=>e;switch(e.type){case`Sequence`:{let n=e.normalizers.map(e=>we(e,t));return e=>n.reduce((e,t)=>t(e),e)}case`Precompiled`:{let n=t&&t.get(e.precompiled_charsmap)||new Se(e.precompiled_charsmap);return t&&t.set(e.precompiled_charsmap,n),e=>n.normalize(e)}case`Prepend`:return t=>t.length?e.prepend+t:t;case`Replace`:{if(e.pattern.String!==void 0)return t=>t.split(e.pattern.String).join(e.content);let t=Ce(e.pattern.Regex);return n=>n.replace(t,()=>e.content)}case`Strip`:return t=>(e.strip_left&&(t=t.replace(/^\s+/u,``)),e.strip_right&&(t=t.replace(/\s+$/u,``)),t);case`NFKC`:return e=>e.normalize(`NFKC`);case`NFC`:return e=>e.normalize(`NFC`);case`Lowercase`:return e=>e.toLowerCase();default:throw Error(`tokenizer: normalizer `+e.type+` is not supported`)}}let Te=/^<0x([0-9A-Fa-f]{2})>$/;var Ee=class e{static async load(t,n){let r=await fetch(t);if(!r.ok)throw Error(`tokenizer fetch failed: ${r.status} ${t}`);return new e(await r.json(),n)}static fromJSON(t,n){return new e(t,n)}constructor(e,t={}){let n=e.model;if(n.type!==`BPE`)throw Error(`tokenizer: only BPE models are supported`);this.vocab=new Map(Object.entries(n.vocab)),this.pieces=[];for(let[e,t]of this.vocab)this.pieces[t]=e;this.special=/* @__PURE__ */ new Set;for(let t of e.added_tokens||[])this.pieces[t.id]=t.content,t.special&&this.special.add(t.id);if(this.byteOf=/* @__PURE__ */ new Map,this.byteId=(/* @__PURE__ */ new Int32Array(256)).fill(-1),n.byte_fallback)for(let[e,t]of this.vocab){let n=Te.exec(e);if(n){let e=parseInt(n[1],16);this.byteOf.set(t,e),this.byteId[e]=t}}this.unk=n.unk_token!=null&&this.vocab.has(n.unk_token)?this.vocab.get(n.unk_token):null,this.merges=/* @__PURE__ */ new Map,(n.merges||[]).forEach((e,t)=>{let[n,r]=typeof e==`string`?e.split(` `):e;this.merges.set(n+` `+r,t)}),this._norm=we(e.normalizer,t.shared),this._utf8=new TextDecoder(`utf-8`,{fatal:!1}),this._enc=new TextEncoder}id(e){return this.vocab.get(e)}isSpecial(e){return this.special.has(e)}_decodePieces(e){let t=``,n=[],r=()=>{n.length&&(t+=this._utf8.decode(new Uint8Array(n)),n=[])};for(let i of e){let e=Te.exec(i);e?n.push(parseInt(e[1],16)):(r(),t+=i.split(`▁`).join(` `))}return r(),t.startsWith(` `)?t.slice(1):t}decode(e,{skipSpecial:t=!0}={}){let n=[];for(let r of e){if(t&&this.special.has(r))continue;let e=this.pieces[r];e!==void 0&&n.push(e)}return this._decodePieces(n)}pieceText(e){return this._decodePieces([e])}normalize(e){return this._norm(e)}_bpe(e){let t=[];for(let n of e){if(this.vocab.has(n)){t.push(n);continue}let e=this._enc.encode(n);if(e.every(e=>this.byteId[e]>=0))for(let n of e)t.push(this.pieces[this.byteId[n]]);else this.unk!==null&&t[t.length-1]!==this.pieces[this.unk]&&t.push(this.pieces[this.unk])}for(;;){let e=1/0,n=-1;for(let r=0;r+1<t.length;r++){let i=this.merges.get(t[r]+` `+t[r+1]);i!==void 0&&i<e&&(e=i,n=r)}if(n<0)break;t.splice(n,2,t[n]+t[n+1])}return t}tokenize(e){return this._bpe(this.normalize(e))}encode(e){return this.tokenize(e).map(e=>this.vocab.get(e))}},W=class extends Error{why;constructor(e,t){super(t),this.why=e}};let De=async()=>(await navigator.storage.getDirectory()).getDirectoryHandle(`voice`,{create:!0}),Oe=e=>new Promise(t=>setTimeout(t,e)),ke=2e4;async function Ae(e,t,n){for(let r=1;;r++){let i=[],a=new AbortController,o=setTimeout(()=>a.abort(),ke);try{let r=await fetch(`/api/voice/file?name=${encodeURIComponent(e.name)}&at=${t}`,{headers:n?{"X-Clio-Web":n}:{},signal:a.signal});if(!r.ok)throw r.status<500?new W(`net`,`HTTP ${r.status}`):/* @__PURE__ */ Error(`HTTP ${r.status}`);let s=r.body?.getReader();for(let e=await s?.read();e?.value;e=await s?.read())i.push(e.value),clearTimeout(o),o=setTimeout(()=>a.abort(),ke);return je(i)}catch(e){if(e instanceof W)throw e;if(i.length)return je(i);if(r===6)throw new W(`net`,e instanceof Error?e.message:String(e));await Oe(1e3*2**r)}finally{clearTimeout(o)}}}function je(e){let t=new Uint8Array(e.reduce((e,t)=>e+t.length,0)),n=0;for(let r of e)t.set(r,n),n+=r.length;return t}var Me=class e{open=[];static async open(t){let n=new e,r=await De();for await(let e of r.keys())t.some(t=>t.sha256===e)||await r.removeEntry(e);try{for(let e of t){let t=await r.getFileHandle(e.sha256,{create:!0});n.open.push({file:e,h:await t.createSyncAccessHandle()})}}catch(e){throw n.close(),e}return n}async fill(e,t){let n=this.open.map(({file:e,h:t})=>Math.min(t.getSize(),e.size)).reduce((e,t)=>e+t,0);for(let{file:r,h:i}of this.open){for(let a=i.getSize();a<r.size;){let o=await Ae(r,a,e);if(!o.length)throw new W(`net`,`${r.name} is short`);let s;try{s=i.write(o,{at:a}),i.flush()}catch(e){throw this.full(e instanceof Error?e.message:String(e))}if(s<o.length)throw this.full(`${r.name}: ${s} of ${o.length}`);a+=s,t(n+=s)}let a=new Uint8Array(await crypto.subtle.digest(`SHA-256`,this.read(i,0,i.getSize())));if(Array.from(a,e=>e.toString(16).padStart(2,`0`)).join(``)!==r.sha256)throw i.truncate(0),new W(`damaged`,r.name)}}full(e){for(let{h:e}of this.open)e.truncate(0);return new W(`full`,e)}read(e,t,n){let r=new Uint8Array(n);return e.read(r,{at:t}),r}json(e){let t=this.open.find(t=>t.file.name===e);return t&&JSON.parse(new TextDecoder().decode(this.read(t.h,0,t.file.size)))}weights(){let e=this.open.filter(e=>e.file.name.startsWith(`weights-`)),t=(t,n)=>{let r=new Uint8Array(n-t),i=0;for(let{file:a,h:o}of e){let[e,s]=[Math.max(t,i),Math.min(n,i+a.size)];e<s&&o.read(r.subarray(e-t,s-t),{at:e-i}),i+=a.size}return r};return{slice:t,subarray:t}}close(){for(let{h:e}of this.open)e.close();this.open=[]}};let G=self,K,Ne,Pe=`es`,Fe,q=new a,J=[],Y=0,X=0,Z=0,Q=!1,Ie=!1;async function Le(t,n){let r=await Me.open(t);try{await r.fill(n,e=>G.postMessage({type:`got`,got:e})),G.postMessage({type:`loading`});let t=performance.now(),i=await navigator.gpu?.requestAdapter({powerPreference:`high-performance`});if(!i)throw new W(`nogpu`,`no WebGPU adapter`);let a=await i.requestDevice();a.lost.then(e=>$(new W(`gpu`,e.message))),a.onuncapturederror=e=>$(new W(`gpu`,e.error.message)),K=await I.fromBytes(a,r.json(`manifest.json`),r.weights(),{timestamps:!1,maxSeconds:25}),Ne=new Ee(r.json(`tokenizer.json`)),await Re(new Float32Array(e)),G.postMessage({type:`ready`,seconds:(performance.now()-t)/1e3,gpu:[i.info.vendor,i.info.architecture].filter(Boolean).join(` `)})}finally{r.close()}ze()}async function Re(t){if(!K||!Ne)return``;await K.encode(xe(t));let n=Math.min(512,40+Math.ceil(12*t.length/e)),{ids:r}=await K.decode(K.prompt(Pe,`verbatim`),{maxLength:n});return Ne.decode(r).trim()}async function ze(){if(!Ie&&K){Ie=!0;try{for(;;){let t=J.shift(),n=t?.x??(Q?void 0:q.open());if(!n)break;let r=n.length/e;if(!t&&(n.length-X<8e3||r*Z>2))break;t||(X=n.length);let[i,a]=[Date.now(),t?.at??Y],o=await Re(n),s=Date.now();Z=(s-i)/1e3/r,t&&(X=0),G.postMessage({type:t?`firm`:`open`,text:o,pace:{late:(s-a)/1e3,work:Z}})}Q&&(Q=!1,G.postMessage({type:`done`}))}catch(e){$(e)}finally{Ie=!1}}}function $(e){let t=e instanceof Error?e.message:String(e);G.postMessage({type:`failed`,why:e instanceof W?e.why:`gpu`,said:t})}G.onmessage=({data:e})=>{if(e.type===`load`)Le(e.files,e.csrf).catch($);else if(e.type===`start`)Pe=e.lang,Fe=new n(e.rate),q=new a,J=[],X=0;else if(e.type===`sound`)Y=e.at,J.push(...q.push(Fe?.push(e.x)??/* @__PURE__ */ new Float32Array).map(e=>({x:e,at:Y}))),ze();else{let e=q.finish();e&&J.push({x:e,at:Y}),Q=!0,ze()}}})();