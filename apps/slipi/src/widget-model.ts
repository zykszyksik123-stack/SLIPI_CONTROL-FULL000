export type WidgetConfig = {
  cpu:boolean; gpu:boolean; ram:boolean; ping:boolean; fps:boolean;
  size:number; alpha:number; position:number; scale:number; x:number|null; y:number|null;
  pinned:boolean; editing:boolean; theme:string; actions:boolean; enabled?:boolean; manualEnabled?:boolean|null;
};
export type WidgetReadings = { fps:number|null; cpu:number|null; gpu:number|null; ram:number|null; ping:number|null };
export const emptyReadings = ():WidgetReadings => ({fps:null,cpu:null,gpu:null,ram:null,ping:null});
// Initial bounds until the overlay has measured the actual text. Native windows
// then follow the strip's natural width, including the optional FPS graph.
export const metricWidths = {fps:164,cpu:56,gpu:56,ram:56,ping:68} as const;
export const widgetKeys = ["fps","cpu","gpu","ram","ping"] as const;
export function widgetLayout(settings:WidgetConfig) {
  const unit=settings.size/12;
  const count=widgetKeys.filter(key=>settings[key]).length;
  const content=8+Math.max(0,count-1)*9+widgetKeys.reduce((total,key)=>total+(settings[key]?metricWidths[key]:0),0);
  const width=Math.ceil(Math.max(settings.editing?360:140,content*unit));
  const barHeight=settings.size+8;
  return {width,barHeight,height:barHeight+(settings.editing?(settings.actions?84:54):0)};
}
export function appendFpsSample(history:Array<number|null>,sample:number|null):Array<number|null> {
  const value=sample!==null&&Number.isFinite(sample)&&sample>=0?sample:null;
  return [...history,value].slice(-48);
}
export function fpsHistory(history:Array<number|null>) {
  const valid=history.filter((v):v is number=>v!==null&&Number.isFinite(v)&&v>=0);
  const min=valid.length?Math.min(...valid):null,max=valid.length?Math.max(...valid):null;
  const low=min??0,range=Math.max(1,(max??0)-low);
  const segments:string[]=[];let points:string[]=[];
  history.forEach((value,index)=>{
    if(value===null||!Number.isFinite(value)||value<0){if(points.length)segments.push(points.join(" "));points=[];return;}
    points.push(`${(index/47*64).toFixed(2)},${(13-(value-low)/range*11).toFixed(2)}`);
  });
  if(points.length)segments.push(points.join(" "));
  return {min,max,segments};
}
