import { memo, useEffect, useMemo, useState, type ReactNode } from "react";

export type CrosshairDesign = {
  id: string; name: string; category?: string; favorite?: boolean; builtIn?: boolean; legacy?: unknown;
  kind?: string; color: string; size: number; thickness: number; gap: number; dot: boolean; pixels: [number, number][];
};

type Layer = Record<string, unknown>;
export type CrosshairLayerModel = Layer;
export type AnimationValue = number | string;
export type CrosshairKeyframe = { Time: number; Value: AnimationValue };
export type CrosshairTrack = { Layer: number; Property: string; Keyframes: CrosshairKeyframe[] };
export type CrosshairAnimation = { Enabled: boolean; Duration: number; Trigger: "fire" | "aim" | "auto"; Activation: "hold" | "press"; Release: "reset" | "pause" | "reverse"; Loop: boolean; Tracks: CrosshairTrack[] };
export const animatedProperties = ["FillColor", "FillOpacity", "FillBlur", "OutlineColor", "OutlineOpacity", "OutlineWidth", "OutlineBlur", "Length", "Thickness", "Gap", "Radius", "Size", "Rotation", "X", "Y", "Scale", "Rounding"] as const;
export const defaultAnimation = (): CrosshairAnimation => ({ Enabled: false, Duration: 300, Trigger: "fire", Activation: "hold", Release: "reset", Loop: false, Tracks: [] });
export const legacyOf = (design: CrosshairDesign): Record<string, unknown> => design.legacy && typeof design.legacy === "object" && !Array.isArray(design.legacy) ? design.legacy as Record<string, unknown> : {};
// Designs are immutable. Parse and validate tracks once per edit, never per frame.
const animationCache = new WeakMap<CrosshairDesign, CrosshairAnimation>();
const idleAnimation=defaultAnimation();
export function crosshairAnimation(design: CrosshairDesign): CrosshairAnimation {
  const cached=animationCache.get(design);if(cached)return cached;
  const value=legacyOf(design).Animation;
  if (!value || typeof value !== "object" || Array.isArray(value)) return idleAnimation;
  const raw=value as Record<string, unknown>, fallback=defaultAnimation();
  const duration=Math.max(50, Math.min(60000, Number(raw.Duration) || 300));
  const tracks:CrosshairTrack[]=Array.isArray(raw.Tracks) ? raw.Tracks.slice(0,128).flatMap((entry):CrosshairTrack[]=>{
    if(!entry || typeof entry!=="object") return [];
    const track=entry as Record<string,unknown>,index=Number(track.Layer),property=String(track.Property);
    if(!Number.isInteger(index)||index<0||!animatedProperties.includes(property as typeof animatedProperties[number])||!Array.isArray(track.Keyframes))return [];
    const colors=property.endsWith("Color");
    const keyframes=track.Keyframes.slice(0,256).flatMap((item):CrosshairKeyframe[]=>{
      if(!item||typeof item!=="object")return [];
      const frame=item as Record<string,unknown>,time=Number(frame.Time),v=frame.Value;
      if(!Number.isFinite(time)||(colors ? typeof v!=="string"||!/^#[0-9a-f]{6}$/i.test(v) : typeof v!=="number"||!Number.isFinite(v)))return [];
      return [{Time:Math.max(0,Math.min(duration,time)),Value:v as AnimationValue}];
    }).sort((a,b)=>a.Time-b.Time);
    // The last keyframe at a given instant wins deterministically.
    return [{Layer:index,Property:property,Keyframes:[...new Map(keyframes.map(frame=>[frame.Time,frame])).values()]}];
  }) : [];
  const result:CrosshairAnimation={Enabled:raw.Enabled===true,Duration:duration,Trigger:["fire","aim","auto"].includes(String(raw.Trigger))?raw.Trigger as CrosshairAnimation["Trigger"]:fallback.Trigger,Activation:raw.Activation==="press"?"press":"hold",Release:["reset","pause","reverse"].includes(String(raw.Release))?raw.Release as CrosshairAnimation["Release"]:"reset",Loop:raw.Loop===true,Tracks:tracks};
  animationCache.set(design,result);return result;
}
export function setCrosshairAnimation(design:CrosshairDesign, animation:CrosshairAnimation):CrosshairDesign { return {...design,legacy:{...legacyOf(design),Animation:animation}}; }
export function interpolateKeyframes(frames:CrosshairKeyframe[],time:number):AnimationValue|undefined {
  if(!frames.length)return undefined;
  if(time<=frames[0].Time)return frames[0].Value;
  if(time>=frames[frames.length-1].Time)return frames[frames.length-1].Value;
  let left=1,right=frames.length-1;while(left<right){const mid=(left+right)>>>1;if(frames[mid].Time<time)left=mid+1;else right=mid;}
  const a=frames[left-1],b=frames[left],ratio=(time-a.Time)/(b.Time-a.Time);
  if(typeof a.Value==="number"&&typeof b.Value==="number")return a.Value+(b.Value-a.Value)*ratio;
  if(typeof a.Value==="string"&&typeof b.Value==="string") {
    const from=parseInt(a.Value.slice(1),16),to=parseInt(b.Value.slice(1),16);
    return "#"+[16,8,0].map(shift=>Math.round(((from>>shift)&255)+(((to>>shift)&255)-((from>>shift)&255))*ratio).toString(16).padStart(2,"0")).join("");
  }
  return a.Value;
}
export function sampleCrosshairAnimation(design:CrosshairDesign,time:number):CrosshairDesign {
  const animation=crosshairAnimation(design);
  if(!animation.Enabled||!animation.Tracks.length)return design;
  const layers=[...layersOf(design)],copied=new Set<number>();
  for(const track of animation.Tracks){const value=interpolateKeyframes(track.Keyframes,Math.max(0,Math.min(animation.Duration,time)));if(layers[track.Layer]&&value!==undefined){if(!copied.has(track.Layer)){layers[track.Layer]={...layers[track.Layer]};copied.add(track.Layer);}layers[track.Layer][track.Property]=value;}}
  return {...design,legacy:{...legacyOf(design),Layers:layers}};
}
const number = (l: Layer, key: string, fallback: number) => { const n = Number(l[key] ?? fallback); return Number.isFinite(n) ? n : fallback; };
const str = (l: Layer, key: string, fallback: string) => typeof l[key] === "string" ? l[key] as string : fallback;
const bool = (l: Layer, key: string, fallback: boolean) => typeof l[key] === "boolean" ? l[key] as boolean : fallback;
const typeNames = ["Cross", "Circle", "Dot", "Lines", "Square", "Triangle", "Arrows", "Brackets", "Segments", "Chevron", "Custom"];

function fromSpec(spec: string, color: string): Layer[] {
  return spec.split(";").map((chunk) => {
    const tokens = chunk.trim().split(/\s+/); const code = tokens[0] || "+";
    const nums = tokens.slice(1).map(Number).filter(Number.isFinite); const n = (i: number, fallback: number) => nums[i] ?? fallback;
    const l: Layer = { Type: "Cross", Name: "Cross", Count: 4, Segments: 4, Length: 6, Thickness: 2, Gap: 3, Size: 4, Radius: 12, Spacing: 4, FillColor: color, FillOpacity: 1, OutlineColor: "#000000", OutlineOpacity: 1, OutlineWidth: 0, Rounding: 0, Scale: 1, ScaleX: 1, ScaleY: 1, Visible: true };
    if (["+", "T", "x"].includes(code)) { l.Length=n(0,6); l.Thickness=n(1,2); l.Gap=n(2,3); if (code === "T") l.Variant="T"; if(code === "x")l.Rotation=45; }
    else if(code === "y"){l.Count=n(0,3);l.Length=n(1,7);l.Thickness=n(2,2);l.Gap=n(3,3);}
    else if(code === "o"){l.Type="Circle";l.Radius=n(0,12);l.Thickness=n(1,2);l.LineStyle=tokens.includes("dash")?"Dashed":tokens.includes("dot")?"Dotted":"Solid";}
    else if(code === "d"||code === "q"){l.Type="Dot";l.Size=n(0,4);l.Count=1;l.Rounding=code==="d"?1:0;}
    else if(code === "r"){l.Type="Dot";l.Count=n(0,3);l.Size=n(1,3);l.Radius=n(2,8);}
    else if(code==="sq"||code==="tri"){l.Type=code==="sq"?"Square":"Triangle";l.Size=n(0,14);l.Thickness=n(1,2);}
    else if(code==="ar"){l.Type="Arrows";l.Count=n(0,4);l.Length=n(1,8);l.Size=n(2,6);l.Gap=n(3,5);l.Variant=tokens.includes("out")?"Out":"In";}
    else if(code==="ch"){l.Type="Chevron";l.Count=n(0,1);l.Size=n(1,12);l.Length=n(2,7);l.Thickness=n(3,2);l.Gap=n(4,0);}
    else if(code==="br"||code==="bs"||code==="bc"){l.Type="Brackets";l.Variant=code==="bs"?"Square":code==="bc"?"Corner":"Round";l.Radius=n(0,15);l.Size=n(0,18);l.Thickness=n(code==="br"?1:2,2);l.Length=n(code==="br"?2:1,80);l.Gap=n(3,8);}
    else if(code==="sg"){l.Type="Segments";l.Segments=n(0,4);l.Radius=n(1,13);l.Thickness=n(2,3);l.Gap=n(3,8);}
    else if(code==="ln"){l.Type="Lines";l.Count=n(0,3);l.Length=n(1,10);l.Thickness=n(2,2);l.Gap=n(3,6);l.Spacing=n(4,4);}
    for(const token of tokens.slice(1)){if(token.startsWith("#"))l.FillColor=token;else if(token.startsWith("%"))l.FillOpacity=Number(token.slice(1))/100;else if(token.startsWith("!"))l.OutlineWidth=Number(token.slice(1));else if(token.startsWith("~"))l.Rounding=Number(token.slice(1));else if(token.startsWith("@"))l.Rotation=number(l,"Rotation",0)+Number(token.slice(1));else if(token.startsWith("y"))l.Y=Number(token.slice(1));}
    return l;
  });
}

const layerCache=new WeakMap<CrosshairDesign,Layer[]>();
function layersOf(design: CrosshairDesign): Layer[] {
  const cached=layerCache.get(design);if(cached)return cached;
  const result=readLayers(design);layerCache.set(design,result);return result;
}
function readLayers(design: CrosshairDesign): Layer[] {
  const legacy = design.legacy && typeof design.legacy === "object" ? design.legacy as Record<string, unknown> : null;
  if (Array.isArray(legacy?.Layers)) return legacy.Layers.filter((item): item is Layer => !!item && typeof item === "object");
  if (typeof legacy?.spec === "string") return fromSpec(legacy.spec, design.color);
  const base: Layer={Type:design.kind==="circle"?"Circle":design.kind==="dot"?"Dot":"Cross",Count:4,Length:design.size/2,Size:design.size/2,Radius:design.size/2,Thickness:design.thickness,Gap:design.gap,FillColor:design.color,FillOpacity:1,OutlineWidth:0,Visible:true};
  return design.dot && design.kind !== "dot" ? [base,{Type:"Dot",Count:1,Size:design.thickness*2,FillColor:design.color,FillOpacity:1,Visible:true}] : [base];
}

export function crosshairLayers(design: CrosshairDesign): CrosshairLayerModel[] { return layersOf(design); }
export function editCrosshairLayer(design: CrosshairDesign, index: number, patch: Record<string, unknown>): CrosshairDesign {
  if (layersOf(design)[index]?.Locked === true && patch.Locked !== false) return design;
  const layers=layersOf(design).map((layer,i)=>i===index?{...layer,...patch}:layer);
  const base=design.legacy&&typeof design.legacy==="object"&&!Array.isArray(design.legacy)?design.legacy as Record<string,unknown>:{};
  return {...design,legacy:{...base,Layers:layers}};
}
export function addCrosshairLayer(design: CrosshairDesign, type: string): CrosshairDesign {
  const layer: Layer={Name:type,Type:type,Visible:true,Locked:false,Variant:"",Count:4,Segments:4,Length:8,Thickness:2,Gap:3,Rounding:0,Size:12,Radius:12,Spacing:4,FillColor:design.color,FillOpacity:1,FillBlur:0,OutlineColor:"#000000",OutlineOpacity:1,OutlineWidth:0,OutlineBlur:0,X:0,Y:0,ScaleX:1,ScaleY:1,Scale:1,Rotation:0,Angle:0,Points:[[0,-8],[7,6],[0,2],[-7,6]],LineStyle:"Solid"};
  const layers=[...layersOf(design),layer]; const base=design.legacy&&typeof design.legacy==="object"&&!Array.isArray(design.legacy)?design.legacy as Record<string,unknown>:{};
  return {...design,legacy:{...base,Layers:layers}};
}
export function removeCrosshairLayer(design: CrosshairDesign, index: number): CrosshairDesign {
  if (layersOf(design)[index]?.Locked === true) return design;
  const layers=layersOf(design).filter((_,i)=>i!==index);const base=design.legacy&&typeof design.legacy==="object"&&!Array.isArray(design.legacy)?design.legacy as Record<string,unknown>:{};
  const animation=crosshairAnimation(design);
  return {...design,legacy:{...base,Layers:layers,...(base.Animation?{Animation:{...animation,Tracks:animation.Tracks.filter(track=>track.Layer!==index).map(track=>({...track,Layer:track.Layer>index?track.Layer-1:track.Layer}))}}:{})}};
}

export function moveCrosshairLayer(design:CrosshairDesign,from:number,to:number):CrosshairDesign {
  const layers=[...layersOf(design)];if(from===to||!layers[from]||to<0||to>=layers.length||layers[from].Locked===true)return design;
  const order=layers.map((_,i)=>i),[moved]=order.splice(from,1);order.splice(to,0,moved);
  const base=legacyOf(design),animation=crosshairAnimation(design);
  return {...design,legacy:{...base,Layers:order.map(i=>layers[i]),...(base.Animation?{Animation:{...animation,Tracks:animation.Tracks.map(track=>({...track,Layer:order.indexOf(track.Layer)})).filter(track=>track.Layer>=0)}}:{})}};
}

/** One immutable edit for an entire selection; locked layers always stay put. */
export function transformCrosshairLayers(design:CrosshairDesign,selection:number[],operation:{x?:number;y?:number;scale?:number;align?:"x"|"y";mirror?:"x"|"y"}):CrosshairDesign {
  const source=layersOf(design),selected=[...new Set(selection)].filter(i=>source[i]&&source[i].Locked!==true);if(!selected.length)return design;
  const cx=selected.reduce((sum,i)=>sum+number(source[i],"X",0),0)/selected.length,cy=selected.reduce((sum,i)=>sum+number(source[i],"Y",0),0)/selected.length;
  const factor=Math.max(.05,Math.min(20,operation.scale??1));
  const layers=source.map((layer,i)=>{if(!selected.includes(i))return layer;let x=number(layer,"X",0),y=number(layer,"Y",0);const patch:Layer={};
    if(operation.align==="x")x=cx;if(operation.align==="y")y=cy;
    if(operation.scale!==undefined){x=cx+(x-cx)*factor;y=cy+(y-cy)*factor;patch.Scale=Math.max(.01,Math.min(20,number(layer,"Scale",1)*factor));}
    if(operation.mirror==="x"){x=2*cx-x;patch.FlipX=!bool(layer,"FlipX",false);}if(operation.mirror==="y"){y=2*cy-y;patch.FlipY=!bool(layer,"FlipY",false);}
    return {...layer,...patch,X:Math.max(-500,Math.min(500,x+(operation.x??0))),Y:Math.max(-500,Math.min(500,y+(operation.y??0)))};
  });
  const base=legacyOf(design),animation=crosshairAnimation(design);
  const tracks=animation.Tracks.map(track=>{
    if(!selected.includes(track.Layer)||!["X","Y","Scale"].includes(track.Property))return track;
    return {...track,Keyframes:track.Keyframes.map(frame=>{if(typeof frame.Value!=="number")return frame;let value=frame.Value;
      if(track.Property==="Scale"){if(operation.scale!==undefined)value=Math.max(.01,Math.min(20,value*factor));}
      else{const axis=track.Property==="X"?"x":"y",center=axis==="x"?cx:cy,original=number(source[track.Layer],track.Property,0);
        if(operation.align===axis)value+=center-original;if(operation.scale!==undefined)value=center+(value-center)*factor;if(operation.mirror===axis)value=2*center-value;value=Math.max(-500,Math.min(500,value+(axis==="x"?operation.x??0:operation.y??0)));}
      return {...frame,Value:value};})};
  });
  return {...design,legacy:{...base,Layers:layers,...(base.Animation?{Animation:{...animation,Tracks:tracks}}:{})}};
}
export function groupCrosshairLayers(design:CrosshairDesign,selection:number[],group?:{id:string;name:string}):CrosshairDesign {
  const source=layersOf(design);return {...design,legacy:{...legacyOf(design),Layers:source.map((layer,i)=>selection.includes(i)&&layer.Locked!==true?{...layer,GroupId:group?.id??"",GroupName:group?.name??""}:layer)}};
}
export function crosshairLayerSelection(design:CrosshairDesign,index:number):number[] {
  const layers=layersOf(design),group=layers[index]?.GroupId;return group?layers.flatMap((layer,i)=>layer.GroupId===group?[i]:[]):layers[index]?[index]:[];
}
export function removeCrosshairLayers(design:CrosshairDesign,selection:number[]):CrosshairDesign {
  return [...new Set(selection)].sort((a,b)=>b-a).reduce((current,index)=>removeCrosshairLayer(current,index),design);
}
export function reorderCrosshairLayers(design:CrosshairDesign,selection:number[],to:number):CrosshairDesign {
  const layers=layersOf(design),moving=layers.flatMap((layer,i)=>selection.includes(i)&&layer.Locked!==true?[i]:[]);if(!moving.length)return design;
  const order=layers.map((_,i)=>i).filter(i=>!moving.includes(i));order.splice(Math.max(0,Math.min(order.length,to)),0,...moving);
  if(order.every((i,index)=>i===index))return design;
  const base=legacyOf(design),animation=crosshairAnimation(design);
  return {...design,legacy:{...base,Layers:order.map(i=>layers[i]),...(base.Animation?{Animation:{...animation,Tracks:animation.Tracks.map(track=>({...track,Layer:order.indexOf(track.Layer)}))}}:{})}};
}

/** Self-contained, compressed exchange code. No upload or external service. */
export async function encodeCrosshairCode(design:CrosshairDesign):Promise<string> {
  const compact={n:design.name,c:design.category,k:design.kind,o:design.color,s:design.size,t:design.thickness,g:design.gap,d:design.dot,p:design.pixels,l:design.legacy};
  const bytes=new TextEncoder().encode(JSON.stringify(compact));if(bytes.length>2_097_152)throw Error("crosshair_code_too_large");
  const compressed=new Uint8Array(await new Response(new Blob([bytes]).stream().pipeThrough(new CompressionStream("deflate"))).arrayBuffer());
  let binary="";for(const byte of compressed)binary+=String.fromCharCode(byte);
  const code="SLIPI1:"+btoa(binary).replace(/\+/g,"-").replace(/\//g,"_").replace(/=+$/,"");
  if(code.length>131_072)throw Error("crosshair_code_too_large");return code;
}
export async function decodeCrosshairCode(code:string):Promise<CrosshairDesign> {
  const value=code.trim();if(!/^SLIPI1:[A-Za-z0-9_-]+$/.test(value)||value.length>131_072)throw Error("crosshair_code_invalid");
  const binary=atob(value.slice(7).replace(/-/g,"+").replace(/_/g,"/")),bytes=Uint8Array.from(binary,c=>c.charCodeAt(0));
  const reader=new Blob([bytes]).stream().pipeThrough(new DecompressionStream("deflate")).getReader();
  const chunks:Uint8Array[]=[];let size=0;
  try{for(;;){const result=await reader.read();if(result.done)break;size+=result.value.byteLength;if(size>2_097_152)throw Error("crosshair_code_too_large");chunks.push(result.value);}}finally{await reader.cancel();}
  const data=new Uint8Array(size);let offset=0;for(const chunk of chunks){data.set(chunk,offset);offset+=chunk.length;}
  const raw=JSON.parse(new TextDecoder().decode(data)) as Record<string,unknown>;
  if(!raw||typeof raw!=="object"||typeof raw.n!=="string"||!raw.n.trim()||raw.n.length>120||typeof raw.o!=="string"||!/^#[0-9a-f]{6}$/i.test(raw.o))throw Error("crosshair_code_invalid");
  const legacy=raw.l&&typeof raw.l==="object"&&!Array.isArray(raw.l)?raw.l as Record<string,unknown>:undefined;
  if(legacy&&Array.isArray(legacy.Layers)&&(legacy.Layers.length>128||legacy.Layers.some(layer=>!layer||typeof layer!=="object"||Array.isArray(layer)||(Array.isArray(layer.Points)&&layer.Points.length>512))))throw Error("crosshair_code_invalid");
  const pixels=Array.isArray(raw.p)?raw.p:[];if(pixels.length>4096||!pixels.every(p=>Array.isArray(p)&&p.length===2&&p.every(v=>typeof v==="number"&&Number.isFinite(v)&&Math.abs(v)<=512)))throw Error("crosshair_code_invalid");
  return {id:`saved-${crypto.randomUUID()}`,name:raw.n,category:typeof raw.c==="string"?raw.c.slice(0,80):"Cross",kind:typeof raw.k==="string"?raw.k:"cross",color:raw.o,size:Math.round(Math.max(1,Math.min(255,Number(raw.s)||16))),thickness:Math.round(Math.max(1,Math.min(255,Number(raw.t)||2))),gap:Math.round(Math.max(0,Math.min(255,Number(raw.g)||0))),dot:raw.d===true,pixels:pixels as [number,number][],legacy,builtIn:false,favorite:false};
}

function polygon(points: [number,number][]) { return points.map(([x,y],i)=>`${i?"L":"M"}${x},${y}`).join(" ")+" Z"; }
function LayerShape({ layer, designColor, pass="fill" }: { layer: Layer; designColor: string; pass?:"fill"|"outline" }): ReactNode {
  const raw = layer.Type; const type = typeof raw === "number" ? (typeNames[raw] || "Cross") : String(raw || "Cross");
  const count=Math.round(Math.max(1,Math.min(36,number(layer,"Count",4)))), len=Math.max(0,number(layer,"Length",6)), thick=Math.max(0,number(layer,"Thickness",2)), gap=Math.max(0,number(layer,"Gap",3)), size=Math.max(0,number(layer,"Size",4)), radius=Math.max(.001,number(layer,"Radius",12));
  const outlining=pass==="outline",outlineWidth=Math.max(0,number(layer,"OutlineWidth",0));
  if(outlining&&outlineWidth===0)return null;
  const fill=outlining?str(layer,"OutlineColor","#000000"):str(layer,"FillColor",designColor),opacity=Math.max(0,Math.min(1,number(layer,outlining?"OutlineOpacity":"FillOpacity",1)));
  const base={fill:outlining?"none":fill,stroke:outlining?fill:"none",strokeWidth:outlining?outlineWidth*2:0,strokeLinejoin:"round" as const,strokeLinecap:"round" as const};
  const rect=(x:number,y:number,w:number,h:number,key:number)=> <rect key={key} x={x} y={y} width={w} height={h} rx={number(layer,"Rounding",0)*Math.min(w,h)/2} {...base}/>;
  const path=(d:string,key:number,stroke=thick,style="Solid",transform?:string)=> <path key={key} d={d} transform={transform} fill="none" stroke={fill} strokeWidth={stroke+(outlining?outlineWidth*2:0)} strokeLinejoin="round" strokeLinecap={style==="Dotted"||number(layer,"Rounding",0)>0?"round":"butt"} strokeDasharray={style==="Dashed"?`${stroke*3} ${stroke*2}`:style==="Dotted"?`0 ${Math.max(.1,stroke*2)}`:undefined} />;
  const shapes: ReactNode[]=[];
  if(type==="Cross") for(let i=0;i<count;i++){if(str(layer,"Variant","")==="T"&&i===0)continue;shapes.push(<g key={i} transform={`rotate(${i*360/count})`}>{rect(-thick/2,-gap-len,thick,len,i)}</g>);}
  else if(type==="Lines") for(let i=0;i<count;i++)shapes.push(rect(-len/2,gap+i*(thick+number(layer,"Spacing",4)),len,thick,i));
  else if(type==="Circle") shapes.push(path(`M ${radius} 0 A ${radius} ${radius} 0 1 1 ${-radius} 0 A ${radius} ${radius} 0 1 1 ${radius} 0`,0,thick,str(layer,"LineStyle","Solid")));
  else if(type==="Dot") for(let i=0;i<count;i++){const a=i*2*Math.PI/count;const r=count===1?0:radius;shapes.push(rect(Math.cos(a)*r-size/2,Math.sin(a)*r-size/2,size,size,i));}
  else if(type==="Square") { if(thick<=0)shapes.push(rect(-size/2,-size/2,size,size,0)); else shapes.push(path(`M${-size/2},${-size/2} H${size/2} V${size/2} H${-size/2} Z`,0,thick)); }
  else if(type==="Triangle") for(let i=0;i<count;i++){const h=size/Math.sqrt(3);const d=polygon([[0,-h],[h*.866,h/2],[-h*.866,h/2]]);shapes.push(<path key={i} d={d} transform={`rotate(${i*360/count}) translate(0 ${count===1?0:-radius})`} {...base}/>);}
  else if(type==="Arrows") for(let i=0;i<count;i++){const out=str(layer,"Variant","")==="Out";const tip=out?gap+len:gap, back=out?gap:gap+len;const d=polygon([[0,-tip],[size/2,-back],[-size/2,-back]]);shapes.push(<path key={i} d={d} transform={`rotate(${i*360/count})`} {...base}/>);}
  else if(type==="Chevron") for(let i=0;i<count;i++)shapes.push(path(`M${-size/2},${gap+len} L0,${gap} L${size/2},${gap+len}`,i,thick,"Solid",`rotate(${i*360/count})`));
  else if(type==="Brackets") { const variant=str(layer,"Variant","Round");if(variant==="Corner"){const h=size/2;[[-1,-1],[1,-1],[1,1],[-1,1]].forEach(([sx,sy],i)=>shapes.push(path(`M${sx*h},${sy*(h-len)} L${sx*h},${sy*h} L${sx*(h-len)},${sy*h}`,i,thick)));}else if(variant==="Square"){for(const s of [-1,1])shapes.push(path(`M${s*gap},${-size/2} L${s*(gap+len)},${-size/2} L${s*(gap+len)},${size/2} L${s*gap},${size/2}`,s,thick));}else {const sweep=Math.min(len,179);for(const start of [90-sweep/2,270-sweep/2]){const a=start*Math.PI/180,b=(start+sweep)*Math.PI/180;shapes.push(path(`M${radius*Math.cos(a)},${radius*Math.sin(a)} A${radius},${radius} 0 0 1 ${radius*Math.cos(b)},${radius*Math.sin(b)}`,start,thick));}}}
  else if(type==="Segments"||type==="Arcs") {const segments=type==="Arcs"?count:Math.round(Math.max(1,Math.min(36,number(layer,"Segments",4)))), sweep=Math.max(.01,Math.min(359.9,360/segments-(type==="Arcs"?Math.max(0,number(layer,"SegmentGap",40)):gap/(2*Math.PI*radius)*360)));for(let i=0;i<segments;i++){const a=(i*360/segments-sweep/2)*Math.PI/180,b=(i*360/segments+sweep/2)*Math.PI/180;shapes.push(path(`M${radius*Math.cos(a)},${radius*Math.sin(a)} A${radius},${radius} 0 ${sweep>180?1:0} 1 ${radius*Math.cos(b)},${radius*Math.sin(b)}`,i,thick));}}
  else if(type==="Custom"&&Array.isArray(layer.Points)){const pts=layer.Points.filter((p):p is [number,number]=>Array.isArray(p)&&p.length>=2&&Number.isFinite(Number(p[0]))&&Number.isFinite(Number(p[1]))).map(p=>[Number(p[0]),Number(p[1])] as [number,number]);if(pts.length>1)shapes.push(<path key="custom" d={polygon(pts)} {...base}/>);}
  const blur=Math.max(0,Math.min(30,number(layer,outlining?"OutlineBlur":"FillBlur",0)));
  return <g opacity={opacity} style={{filter:blur>0?`blur(${blur}px)`:undefined}}>{shapes}</g>;
}

export class CrosshairPlayback {
  time=0;running=false;pressed=false;direction=1;
  constructor(readonly animation:CrosshairAnimation,start=0){this.time=Math.max(0,Math.min(animation.Duration,start));}
  trigger(pressed:boolean){
    if(pressed){if(this.pressed)return;this.pressed=true;this.direction=1;if(this.animation.Activation==="press"||this.time>=this.animation.Duration)this.time=0;this.running=true;}
    else{this.pressed=false;if(this.animation.Activation!=="hold")return;if(this.animation.Release==="reverse"){this.direction=-1;this.running=this.time>0;}else{this.running=false;if(this.animation.Release==="reset")this.time=0;}}
  }
  advance(elapsed:number){
    if(!this.running)return this.time;
    this.time+=Math.max(0,elapsed)*this.direction;
    if(this.direction>0&&this.time>=this.animation.Duration){if(this.animation.Loop&&(this.animation.Trigger==="auto"||this.pressed||this.animation.Activation==="press"))this.time%=this.animation.Duration;else{this.time=this.animation.Duration;this.running=false;}}
    if(this.direction<0&&this.time<=0){this.time=0;this.running=false;}
    return this.time;
  }
}
type PlaybackOptions={time:number;playing:boolean;onFrame?:(time:number)=>void;onFinish?:(time:number)=>void};
export function useCrosshairAnimationTime(design:CrosshairDesign,animate:boolean,manual?:PlaybackOptions) {
  const [time,setTime]=useState(manual?.time??0),animation=useMemo(()=>animate?crosshairAnimation(design):idleAnimation,[design,animate]);
  const start=manual?.time??0,playing=manual?.playing,onFrame=manual?.onFrame,onFinish=manual?.onFinish,isManual=!!manual;
  useEffect(()=>{
    const clock=new CrosshairPlayback(animation,start);setTime(start);
    if(!animate||!animation.Enabled||!animation.Tracks.length)return;
    let frame=0,previous=performance.now(),disposed=false;
    const publish=()=>{setTime(clock.time);onFrame?.(clock.time);};
    const tick=(now:number)=>{
      frame=0;if(disposed||!clock.running||document.visibilityState==="hidden")return;
      // Cap to 60 paints/sec even on 240 Hz displays. No work while idle/hidden.
      if(now-previous>=15){clock.advance(now-previous);previous=now;publish();}
      if(clock.running)frame=requestAnimationFrame(tick);else onFinish?.(clock.time);
    };
    const schedule=()=>{if(!frame&&clock.running&&document.visibilityState!=="hidden"){previous=performance.now();frame=requestAnimationFrame(tick);}};
    const event=(value:Event)=>{if(isManual)return;const detail=(value as CustomEvent<{trigger:string;pressed:boolean}>).detail;if(!detail||detail.trigger!==animation.Trigger)return;
      // Account for the time since the last frame before changing direction.
      if(clock.running){clock.advance(performance.now()-previous);previous=performance.now();}
      clock.trigger(detail.pressed);publish();if(clock.running)schedule();else{cancelAnimationFrame(frame);frame=0;}
    };
    const visibility=()=>{cancelAnimationFrame(frame);frame=0;if(document.visibilityState!=="hidden")schedule();};
    const blur=()=>{if(!isManual&&animation.Trigger!=="auto"){clock.trigger(false);publish();if(!clock.running){cancelAnimationFrame(frame);frame=0;}}};
    clock.running=isManual?playing===true:animation.Trigger==="auto";if(isManual)clock.pressed=true;schedule();
    window.addEventListener("slipi-crosshair-trigger",event);window.addEventListener("blur",blur);document.addEventListener("visibilitychange",visibility);
    return()=>{disposed=true;cancelAnimationFrame(frame);window.removeEventListener("slipi-crosshair-trigger",event);window.removeEventListener("blur",blur);document.removeEventListener("visibilitychange",visibility);};
  },[animation,animate,start,playing,isManual,onFrame,onFinish]);
  return time;
}

const RenderLayer=memo(function RenderLayer({source,mask,designColor}:{source:Layer;mask:string;designColor:string}){
  const layer=mask.toLowerCase()!=="#ffffff"?{...source,FillColor:mask}:source;
  return <g transform={`translate(${number(layer,"X",0)} ${number(layer,"Y",0)}) scale(${bool(layer,"FlipX",false)?-1:1} ${bool(layer,"FlipY",false)?-1:1}) rotate(${number(layer,"Rotation",0)}) scale(${number(layer,"ScaleX",1)*number(layer,"Scale",1)} ${number(layer,"ScaleY",1)*number(layer,"Scale",1)}) rotate(${number(layer,"Angle",0)})`}><LayerShape layer={layer} designColor={designColor} pass="outline"/><LayerShape layer={layer} designColor={designColor}/></g>;
});

export const CrosshairParts=memo(function CrosshairParts({ design, animate=false, timeMs, viewport }: { design: CrosshairDesign; animate?:boolean; timeMs?:number; viewport?:{x:number;y:number;width:number;height:number} }) {
  const runningTime=useCrosshairAnimationTime(design,animate&&timeMs===undefined);
  const rendered=(animate||timeMs!==undefined)?sampleCrosshairAnimation(design,timeMs??runningTime):design;
  const layers=layersOf(rendered),legacy=legacyOf(rendered),display=legacy.Display&&typeof legacy.Display==="object"?legacy.Display as Record<string,unknown>:{};
  const half=display.HalfPixel===true?.5:0, mask=str(display,"ColorMask","#ffffff");
  return <svg xmlns="http://www.w3.org/2000/svg" className="slipi-crosshair-svg" width={viewport?.width} height={viewport?.height} viewBox={viewport?`${viewport.x} ${viewport.y} ${viewport.width} ${viewport.height}`:"0 0 160 160"} preserveAspectRatio="xMidYMid meet" aria-hidden="true"><g opacity={Math.max(0,Math.min(1,number(display,"Opacity",1)))} transform={`translate(${80+number(display,"OffsetX",0)+half} ${80+number(display,"OffsetY",0)+half}) scale(${Math.max(.01,number(display,"Scale",1))})`}>{layers.map((source,index)=>bool(source,"Visible",true)?<RenderLayer key={index} source={source} mask={mask} designColor={rendered.color}/>:null)}{rendered.pixels?.map(([x,y])=><rect key={`p-${x}-${y}`} x={(x-7)*4} y={(y-7)*4} width="4" height="4" fill={mask.toLowerCase()!=="#ffffff"?mask:rendered.color}/>)}</g></svg>;
});
