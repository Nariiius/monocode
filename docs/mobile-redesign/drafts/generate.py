"""Generate self-contained SVG review drafts; no app code or external assets."""
from pathlib import Path
from html import escape
import xml.etree.ElementTree as ET

OUT = Path(__file__).parent
W, H = 402, 874

def text(x, y, value, size=14, fill="#29292b", weight=400):
    return f'<text x="{x}" y="{y}" font-size="{size}" fill="{fill}" font-weight="{weight}">{escape(value)}</text>'
def rect(x, y, w, h, r=16, fill="#efeff1", stroke="none"):
    return f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{r}" fill="{fill}" stroke="{stroke}"/>'
def line(x,y,a,b,color="#dedee1",width=1):
    return f'<path d="M{x} {y}L{a} {b}" stroke="{color}" stroke-width="{width}" fill="none" stroke-linecap="round"/>'
def glass(x,y,w,h,r=24):
    return rect(x,y,w,h,r,"url(#glass)","#fff")
def pill(x,y,w,label,active=False):
    return rect(x,y,w,30,15,"#e9e9ec" if active else "#fafafa","#fff")+text(x+12,y+20,label,12,weight=500)
def icon(kind,x,y,color="#333"):
    paths={
        "new":"M3 17V7a3 3 0 0 1 3-3h6 M10 14l2-5 7-7 3 3-7 7-5 2 M16 4l3 3 M3 17h14v-6",
        "files":"M2 6h7l2 3h11v12H2z",
        "usage":"M3 21V13h4v8 M10 21V7h4v14 M17 21V2h4v19",
        "sidebar":"M4 3h16v18H4z M10 3v18",
        "search":"M16 16l6 6 M18 10a8 8 0 1 1-16 0 8 8 0 0 1 16 0",
        "filter":"M2 5h20 M2 12h20 M2 19h20 M7 2v6 M16 9v6 M9 16v6",
        "back":"M15 3L6 12l9 9",
        "plus":"M12 3v18 M3 12h18",
        "mic":"M9 4a3 3 0 0 1 6 0v8a3 3 0 0 1-6 0z M5 10v2a7 7 0 0 0 14 0v-2 M12 19v4",
        "more":"M3 12h1 M11 12h1 M19 12h1",
        "send":"M12 21V3 M4 11l8-8 8 8",
    }
    return f'<g transform="translate({x} {y})" fill="none" stroke="{color}" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="{paths[kind]}"/></g>'
def status():
    return text(27,39,"9:41",15,weight=600)+rect(143,16,116,29,16,"#171719")+text(326,39,"●  ▰",13)
def header(selected="New"):
    s=glass(17,65,44,44,22)+icon("sidebar",27,75)
    s+=glass(105,65,191,44,22)+rect(110 if selected=="New" else 199,69,91,36,18,"#e8e8ea")
    s+=icon("new",120,77)+text(148,93,"New",14,weight=600)
    s+=icon("files",206,77)+text(235,93,"Files",14,weight=600)
    return s+glass(341,65,44,44,22)+icon("usage",351,75)+text(20,145,"Monocode",16,weight=650)+text(20,166,"mobile-polish  ·  2 changed files",12,"#77777c")
def titlebar(title,sub=""):
    return glass(17,65,43,43,22)+icon("back",27,75)+text(76,91,title,20,weight=650)+(text(76,111,sub,11,"#77777c") if sub else "")
def composer(y=770,label="Plan, ask, build…",send=False):
    s=glass(18,y,366,61,30)+rect(26,y+10,40,40,20,"#eaeaec")+icon("plus",34,y+18)
    s+=text(79,y+37,label,16,"#77777c")+rect(335,y+10,40,40,20,"#eaeaec")
    return s+icon("send" if send else "mic",343,y+18)
def homebar():
    return rect(142,856,118,4,2,"#222")
def card(x,y,w,h,title,detail=""):
    return glass(x,y,w,h,22)+text(x+16,y+29,title,15,weight=600)+(text(x+16,y+51,detail,12,"#77777c") if detail else "")
def row(y,title,sub,right=""):
    return text(24,y,title,16,weight=550)+text(24,y+25,sub,12,"#7b7b80")+text(338,y+25,right,11,"#929297")+line(24,y+44,378,y+44)

def sessions():
    s=header()
    s+=text(22,211,"Sessions",23,weight=650)+text(310,210,"Recent",12,"#77777c")
    s+=row(254,"Polish the mobile workspace","Sonnet  ·  mobile-polish","2m")
    s+=row(337,"Simplify project navigation","GPT-5  ·  mobile-polish","45m")
    s+=row(420,"Review connection tests","Sonnet  ·  main","3h")
    s+=text(24,704,"Search and filters stay above the composer",11,"#929297")
    s+=glass(18,718,366,40,20)+icon("search",34,726)+text(68,744,"Search sessions",13,"#77777c")
    s+=line(306,727,306,749)+icon("filter",329,726)
    return s+composer()+homebar()

def explorer():
    s=header("Files")
    s+=pill(18,187,94,"Repository",True)+pill(121,187,93,"Changes 2")
    s+=glass(18,235,366,435,25)
    entries=[("▾  src","Folder","",0),("▾  components","Folder","",1),
             ("Composer.tsx","TypeScript","12 KB",2),("SessionList.tsx","TypeScript","8 KB",2),
             ("README.md","Markdown","4 KB",0),("architecture.svg","Image","28 KB",0),
             ("walkthrough.mp4","Video","18 MB",0),("metrics.csv","Table","64 KB",0)]
    for i,(name,kind,size,depth) in enumerate(entries):
        y=268+i*50
        s+=text(34+depth*14,y,name,14,weight=500)+text(34+depth*14,y+18,kind,10,"#929297")
        s+=text(326,y,size,10,"#929297")
        if i<7:s+=line(33,y+29,369,y+29,"#e7e7ea")
    s+=text(25,704,"Preview support follows the desktop",11,"#929297")
    s+=glass(18,775,366,53,26)+icon("search",35,791)+text(71,808,"Find files in this project",14,"#77777c")
    return s+homebar()

def preview():
    s=titlebar("Project brief.pdf","Monocode / docs")
    s+=pill(18,139,92,"Preview",True)+text(287,159,"PDF · 240 KB",11,"#77777c")
    s+=rect(26,196,350,525,4,"#fff","#dedee3")+text(51,247,"Mobile workspace",24,weight=650)
    s+=text(51,277,"Design review · November 2026",11,"#929297")+line(51,300,349,300)
    for i,v in enumerate(["A clearer home for sessions","Fast access to project files","Usage and limits from desktop"]):
        s+=text(51,337+i*47,f"{i+1}.  {v}",13)
    s+=rect(51,483,298,109,8,"#f1f0f7")+text(69,516,"PROJECT SNAPSHOT",10,"#77777c",600)
    s+=text(69,547,"Sessions  ·  Explorer  ·  Usage",14,weight=500)
    s+=glass(84,766,234,47,24)+text(107,795,"‹    Page 1 of 4    ›      ⤢",14)
    return s+homebar()

def usage(limits=False):
    s=titlebar("Usage","Connected desktop · all projects")
    s+=glass(18,139,366,42,21)+rect(203 if limits else 22,143,177,34,17,"#e8e8ea")
    s+=text(83,166,"Usage",14,weight=600)+text(250,166,"Provider limits",14,weight=600)
    if limits:
        s+=pill(18,198,115,"All accounts",True)+text(263,219,"Refresh",12,"#77777c")
        for y,provider,account,a,b in [(251,"Claude Code","Personal",.24,.61),(482,"Codex","Work",.43,.28)]:
            s+=glass(18,y,366,210,25)+text(35,y+32,provider,19,weight=600)+text(35,y+55,account,12,"#77777c")
            for dy,label,p,reset in [(88,"Session",a,"3h"),(144,"Weekly",b,"4d")]:
                s+=text(35,y+dy,label,12)+text(284,y+dy,f"{int(p*100)}% used",11,"#77777c")
                s+=rect(35,y+dy+11,331,6,3,"#e8e8ed")+rect(35,y+dy+11,331*p,6,3,"#9187bb")
                s+=text(35,y+dy+34,f"Resets in {reset}",10,"#929297")
        s+=text(24,740,"Desktop-reported limits · last refreshed now",11,"#929297")
    else:
        s+=pill(18,198,99,"7 days",True)+pill(126,198,109,"All providers")+pill(244,198,138,"All accounts")
        s+=card(18,251,176,97,"2.4M tokens","Across 18 sessions")
        s+=card(206,251,178,97,"$12.40","Estimated cost")
        s+=glass(18,365,366,205,25)+text(34,395,"Token usage",15,weight=600)
        bars=[45,76,54,110,89,135,97]
        for i,h in enumerate(bars):
            s+=rect(38+i*47,543-h,29,h,6,"#b4a6ce" if i!=5 else "#8e7ba9")
        s+=text(34,558,"Mon    Tue    Wed    Thu    Fri    Sat    Sun",9,"#929297")
        s+=card(18,590,366,72,"Claude Code","1.5M tokens · $8.10")
        s+=card(18,675,366,72,"Codex","900K tokens · $4.30")
    return s+text(22,825,"Layout sample values; real data comes from desktop.",10,"#929297")+homebar()

def chat():
    s=titlebar("Mobile workspace","Monocode · Sonnet")+glass(333,65,51,43,21)+icon("more",347,75)
    s+=rect(73,147,309,60,25,"#e8e8eb")+text(91,172,"Review the session list and composer.",12)+text(91,190,"Keep the Liquid Glass styling.",12)
    s+=text(23,250,"Reviewed 3 files",12,"#929297")
    for i,v in enumerate(["The sessions list and composer can share","one home screen. Opening a conversation","keeps the full screen for the chat."]):
        s+=text(23,283+i*24,v,15)
    s+=glass(18,380,366,47,20)+text(34,408,"Tasks 2/5   ·   Background 2   ·   Queue 2",12,weight=500)
    s+=glass(18,449,366,139,23)+text(34,478,"Files matching @src/",12,"#77777c")
    for y,name in [(507,"components/Composer.tsx"),(535,"workspace/ProjectScreen.tsx"),(563,"sessions/SessionsPage.tsx")]:
        s+=text(34,y,name,13)
    s+=composer(602,"Review @src/",True)
    s+=text(25,690,"Keyboard-open layout · send behavior pending",10,"#929297")
    s+=rect(0,712,402,162,0,"#dfe1e6")
    for r,letters in enumerate(["Q W E R T Y U I O P","A S D F G H J K L","⇧ Z X C V B N M ⌫"]):
        s+=text(22+r*5,744+r*33,letters,18)
    s+=rect(104,818,194,31,7,"#fff")+text(173,839,"space",13)
    return s+homebar()

def activity():
    s=titlebar("Session activity","Polish the mobile workspace")
    s+=pill(18,139,107,"Plan · 2/5",True)+pill(134,139,126,"Background · 2")+pill(269,139,115,"Queue · 2")
    s+=glass(18,195,366,264,25)+text(34,226,"Agent’s plan",17,weight=600)
    rows=[("✓","Inspect the mobile navigation","#6e9a83"),("✓","Draft the session layout","#6e9a83"),
          ("●","Implement the sessions home","#9b83c5"),("○","Add file previews","#929297"),("○","Run simulator checks","#929297")]
    for i,(mark,label,color) in enumerate(rows):
        s+=text(35,263+i*37,mark,15,color)+text(61,263+i*37,label,13)
    s+=text(23,493,"Background work",17,weight=600)
    s+=card(18,510,366,68,"Development server","Running · started 4 minutes ago")
    s+=card(18,589,366,68,"Review agent","Checking the file preview changes")
    s+=text(23,692,"Queued messages · 2",17,weight=600)
    s+=glass(18,710,366,97,22)+text(35,739,"1  Check the narrow-screen layout",12)+text(35,773,"2  Then run the mobile tests",12)
    return s+text(24,832,"Controls follow desktop/provider capabilities.",10,"#929297")+homebar()

def actions():
    s=titlebar("Mobile workspace","Monocode · Sonnet")
    s+=rect(75,156,309,65,26,"#e8e8eb")+text(94,183,"Start with the composer spacing.",13)
    s+=text(24,270,"The draft stays in place when navigating",14)+text(24,294,"between sessions.",14)
    s+=rect(0,335,402,539,31,"url(#glass)","#fff")+rect(177,347,48,4,2,"#cccbd0")
    s+=text(24,389,"Message actions",21,weight=650)
    for i,(title,detail) in enumerate([
        ("Edit and re-run","Desktop rewind or copied-context fallback"),
        ("Retry response","Uses the provider’s supported retry"),
        ("Fork conversation","Preserves the original conversation"),
        ("Copy message","Copy this message’s text")]):
        y=435+i*80
        s+=text(24,y,title,16,weight=550)+text(24,y+23,detail,11,"#77777c")
        if i<3:s+=line(24,y+45,378,y+45)
    return s+text(24,796,"Unavailable actions explain why they cannot run.",11,"#929297")+homebar()

defs='''<defs>
<linearGradient id="glass" x1="0" y1="0" x2="1" y2="1"><stop stop-color="#ffffff" stop-opacity=".96"/><stop offset=".55" stop-color="#f6f6f9" stop-opacity=".93"/><stop offset="1" stop-color="#e9e9ef" stop-opacity=".91"/></linearGradient>
<radialGradient id="bloom"><stop stop-color="#d9cde9" stop-opacity=".35"/><stop offset="1" stop-color="#f7f7f8" stop-opacity="0"/></radialGradient>
</defs>'''
screens=[
("01-sessions-home","Sessions home",sessions),
("02-explorer","Explorer",explorer),
("03-file-preview","File preview",preview),
("04-usage","Usage analytics",usage),
("05-provider-limits","Provider limits",lambda:usage(True)),
("06-chat-completions","Conversation + file mentions",chat),
("07-session-activity","Tasks + background work + queue",activity),
("08-message-actions","Message actions",actions)]
bodies=[]
for name,label,draw in screens:
    body=rect(0,0,W,H,35,"#f7f7f8","#d8d8de")+f'<ellipse cx="350" cy="370" rx="240" ry="290" fill="url(#bloom)"/>'+status()+draw()
    svg=f'<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{H}" viewBox="0 0 {W} {H}" role="img" aria-label="{escape(label)}"><title>{escape(label)} — draft, not implemented</title>{defs}<g font-family="-apple-system,BlinkMacSystemFont,Segoe UI,Arial,sans-serif">{body}</g></svg>'
    ET.fromstring(svg)
    (OUT/f'{name}.svg').write_text(svg)
    bodies.append((label,body))
overview=f'<svg xmlns="http://www.w3.org/2000/svg" width="1780" height="1980" viewBox="0 0 1780 1980">{defs}<g font-family="-apple-system,BlinkMacSystemFont,Segoe UI,Arial,sans-serif">'
overview+=rect(0,0,1780,1980,0,"#eeeeF1")+text(34,43,"Mobile workspace — view drafts v0.1",26,weight=650)+text(34,70,"Glass is approximated in SVG. Sample values only. Send/queue interaction is provisional.",14,"#77777c")
for i,(label,body) in enumerate(bodies):
    x=34+(i%4)*438
    y=113+(i//4)*940
    overview+=text(x,y-13,label,14,weight=600)+f'<g transform="translate({x} {y})">{body}</g>'
overview+='</g></svg>'
ET.fromstring(overview)
(OUT/'00-overview.svg').write_text(overview)
print(f'Generated and XML-validated {len(screens)+1} SVG drafts.')
