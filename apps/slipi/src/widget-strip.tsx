import type {CSSProperties} from "react";
import {fpsHistory,metricWidths,widgetKeys,type WidgetConfig,type WidgetReadings} from "./widget-model";

export function WidgetStrip({settings,readings,history,language="ru"}:{settings:WidgetConfig;readings:WidgetReadings;history:Array<number|null>;language?:"ru"|"en"}) {
  const samples=fpsHistory(history),ru=language==="ru";
  const number=(value:number|null)=>value===null||!Number.isFinite(value)?"NA":String(Math.round(value));
  return <div className="slipi-telemetry-strip" style={{"--widget-unit":settings.size/12} as CSSProperties} aria-label={ru?"Показатели системы":"System readings"}>
    {settings.fps?<div className="slipi-strip-fps" style={{width:metricWidths.fps*settings.size/12}}>
      <b className="slipi-strip-label">FPS</b><span>{number(readings.fps)}</span>
      <span className="slipi-fps-extrema" title={ru?"Минимум / максимум последних 48 измерений":"Minimum / maximum of the last 48 samples"}><i>↓</i>{number(samples.min)}<i>↑</i>{number(samples.max)}</span>
      <svg className="slipi-fps-history" viewBox="0 0 64 16" role="img" aria-label={ru?"История FPS":"FPS history"}>{samples.segments.map((points,index)=><polyline key={index} points={points} fill="none" stroke="currentColor" strokeWidth=".8"/>)}</svg>
    </div>:null}
    {widgetKeys.filter(key=>key!=="fps"&&settings[key]).map(key=><div key={key} className={`slipi-strip-metric metric-${key}`} style={{width:metricWidths[key]*settings.size/12}}><b className="slipi-strip-label">{key.toUpperCase()}</b><span>{number(readings[key])}{readings[key]===null?"":key==="ping"?" ms":"%"}</span></div>)}
    {!widgetKeys.some(key=>settings[key])?<span className="slipi-strip-empty">{ru?"Выберите показатели":"Select readings"}</span>:null}
  </div>;
}
