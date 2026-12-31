import type { ReactNode } from "react";

export type CrosshairDesign = {
  id: string; name: string; category?: string; favorite?: boolean; builtIn?: boolean; legacy?: unknown;
  kind?: string; color: string; size: number; thickness: number; gap: number; dot: boolean; pixels: [number, number][];
};

type Layer = Record<string, unknown>;
export type CrosshairLayerModel = Layer;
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

function layersOf(design: CrosshairDesign): Layer[] {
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
  return {...design,legacy:{...base,Layers:layers}};
}

function polygon(points: [number,number][]) { return points.map(([x,y],i)=>`${i?"L":"M"}${x},${y}`).join(" ")+" Z"; }
function LayerShape({ layer, designColor }: { layer: Layer; designColor: string }): ReactNode {
  const raw = layer.Type; const type = typeof raw === "number" ? (typeNames[raw] || "Cross") : String(raw || "Cross");
  const count=Math.max(1,Math.min(36,number(layer,"Count",4))), len=number(layer,"Length",6), thick=number(layer,"Thickness",2), gap=number(layer,"Gap",3), size=number(layer,"Size",4), radius=number(layer,"Radius",12);
  const fill=str(layer,"FillColor",designColor), opacity=Math.max(0,Math.min(1,number(layer,"FillOpacity",1))), outline=str(layer,"OutlineColor","#000000"), outlineWidth=number(layer,"OutlineWidth",0);
  const base={fill,fillOpacity:opacity,stroke:outlineWidth>0?outline:"none",strokeOpacity:number(layer,"OutlineOpacity",1),strokeWidth:outlineWidth*2,strokeLinejoin:"round" as const,strokeLinecap:"round" as const,paintOrder:"stroke" as const};
  const rect=(x:number,y:number,w:number,h:number,key:number)=> <rect key={key} x={x} y={y} width={w} height={h} rx={number(layer,"Rounding",0)*Math.min(w,h)/2} {...base}/>;
  const path=(d:string,key:number,stroke=thick,style="Solid")=> <path key={key} d={d} fill="none" stroke={fill} strokeOpacity={opacity} strokeWidth={stroke} strokeLinecap={number(layer,"Rounding",0)>0?"round":"butt"} strokeDasharray={style==="Dashed"?`${stroke*3} ${stroke*2}`:style==="Dotted"?`0 ${stroke*2}`:undefined} />;
  const shapes: ReactNode[]=[];
  if(type==="Cross") for(let i=0;i<count;i++){if(str(layer,"Variant","")==="T"&&i===0)continue;const d=`M${-thick/2},${-gap} h${thick} v${-len} h${-thick} Z`;shapes.push(<path key={i} d={d} transform={`rotate(${i*360/count})`} {...base}/>);}
  else if(type==="Lines") for(let i=0;i<count;i++)shapes.push(rect(-len/2,gap+i*(thick+number(layer,"Spacing",4)),len,thick,i));
  else if(type==="Circle") shapes.push(path(`M ${radius} 0 A ${radius} ${radius} 0 1 1 ${-radius} 0 A ${radius} ${radius} 0 1 1 ${radius} 0`,0,thick,str(layer,"LineStyle","Solid")));
  else if(type==="Dot") for(let i=0;i<count;i++){const a=i*2*Math.PI/count;const r=count===1?0:radius;shapes.push(rect(Math.cos(a)*r-size/2,Math.sin(a)*r-size/2,size,size,i));}
  else if(type==="Square") { if(thick<=0)shapes.push(rect(-size/2,-size/2,size,size,0)); else shapes.push(path(`M${-size/2},${-size/2} H${size/2} V${size/2} H${-size/2} Z`,0,thick)); }
  else if(type==="Triangle") for(let i=0;i<count;i++){const h=size/Math.sqrt(3);const d=polygon([[0,-h],[h*.866,h/2],[-h*.866,h/2]]);shapes.push(<path key={i} d={d} transform={`translate(0 ${-radius}) rotate(${i*360/count})`} {...base}/>);}
  else if(type==="Arrows") for(let i=0;i<count;i++){const out=str(layer,"Variant","")==="Out";const tip=out?gap+len:gap, back=out?gap:gap+len;const d=polygon([[0,-tip],[size/2,-back],[-size/2,-back]]);shapes.push(<path key={i} d={d} transform={`rotate(${i*360/count})`} {...base}/>);}
  else if(type==="Chevron") for(let i=0;i<count;i++)shapes.push(path(`M${-size/2},${gap+len} L0,${gap} L${size/2},${gap+len}`,i,thick));
  else if(type==="Brackets") { const variant=str(layer,"Variant","Round");if(variant==="Corner"){const h=size/2;for(const [sx,sy] of [[-1,-1],[1,-1],[1,1],[-1,1]])shapes.push(path(`M${sx*h},${sy*(h-len)} L${sx*h},${sy*h} L${sx*(h-len)},${sy*h}`,sx*sy,thick));}else if(variant==="Square"){for(const s of [-1,1])shapes.push(path(`M${s*gap},${-size/2} L${s*(gap+len)},${-size/2} L${s*(gap+len)},${size/2} L${s*gap},${size/2}`,s,thick));}else {const sweep=Math.min(len,179);for(const start of [90-sweep/2,270-sweep/2]){const a=start*Math.PI/180,b=(start+sweep)*Math.PI/180;shapes.push(path(`M${radius*Math.cos(a)},${radius*Math.sin(a)} A${radius},${radius} 0 0 1 ${radius*Math.cos(b)},${radius*Math.sin(b)}`,start,thick));}}}
  else if(type==="Segments") {const segments=Math.max(1,Math.min(36,number(layer,"Segments",4))), sweep=Math.min(359.9,360/segments-gap/(2*Math.PI*radius)*360);for(let i=0;i<segments;i++){const a=(i*360/segments-sweep/2)*Math.PI/180,b=(i*360/segments+sweep/2)*Math.PI/180;shapes.push(path(`M${radius*Math.cos(a)},${radius*Math.sin(a)} A${radius},${radius} 0 ${sweep>180?1:0} 1 ${radius*Math.cos(b)},${radius*Math.sin(b)}`,i,thick));}}
  else if(type==="Custom"&&Array.isArray(layer.Points)){const pts=layer.Points.filter((p):p is [number,number]=>Array.isArray(p)&&p.length>=2&&Number.isFinite(Number(p[0]))&&Number.isFinite(Number(p[1]))).map(p=>[Number(p[0]),Number(p[1])] as [number,number]);if(pts.length>1)shapes.push(<path key="custom" d={polygon(pts)} {...base}/>);}
  return <g style={{filter:number(layer,"FillBlur",0)>0?`blur(${Math.min(30,number(layer,"FillBlur",0))}px)`:undefined}}>{shapes}</g>;
}

export function CrosshairParts({ design }: { design: CrosshairDesign }) {
  const layers=layersOf(design);
  const legacy=design.legacy&&typeof design.legacy==="object"?design.legacy as Record<string,unknown>:{};const display=legacy.Display&&typeof legacy.Display==="object"?legacy.Display as Record<string,unknown>:{};
  return <svg className="slipi-crosshair-svg" viewBox="0 0 160 160" preserveAspectRatio="xMidYMid meet" aria-hidden="true"><g opacity={Math.max(0,Math.min(1,number(display,"Opacity",1)))} transform={`translate(${80+number(display,"OffsetX",0)} ${80+number(display,"OffsetY",0)}) scale(${number(display,"Scale",1)})`}>{layers.filter((layer)=>bool(layer,"Visible",true)).map((layer,index)=><g key={index} transform={`translate(${number(layer,"X",0)} ${number(layer,"Y",0)}) rotate(${number(layer,"Rotation",0)}) scale(${number(layer,"ScaleX",1)*number(layer,"Scale",1)} ${number(layer,"ScaleY",1)*number(layer,"Scale",1)}) rotate(${number(layer,"Angle",0)})`}><LayerShape layer={layer} designColor={design.color}/></g>)}</g>{design.pixels?.map(([x,y])=><rect key={`p-${x}-${y}`} x={80+(x-7)*4} y={80+(y-7)*4} width="4" height="4" fill={design.color}/>)}</svg>;
}
