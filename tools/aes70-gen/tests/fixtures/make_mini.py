# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Regenerate the fixture: python3 -I tools/aes70-gen/tests/fixtures/make_mini.py tools/aes70-gen/tests/fixtures/mini.xmi
import sys
out=sys.argv[1]
cls=[]  # (id,name,stereo,abstract,pkg,tags,parent,doc,attrs,ops)
def A(name,type=None,initial=None,style=None,doc=None): return dict(name=name,type=type,initial=initial,style=style,doc=doc)
def O(name,style,params,doc=None): return dict(name=name,style=style,params=params,doc=doc)
def P(name,type,direction): return dict(name=name,type=type,dir=direction)
R=lambda t:P("return",t,"return")
C=[]
def add(n,st,pkg,abstract=False,tags=(),parent=None,args=(),doc=None,attrs=(),ops=()):
    C.append(dict(id="EAID_%08X_0000_4000_8000_000000000000"%(len(C)+1),name=n,st=st,pkg=pkg,abs=abstract,tags=tags,parent=parent,args=args,doc=doc,attrs=attrs,ops=ops))
for p in ["OcaUint8","OcaUint16","OcaFloat32","OcaBoolean","OcaString","OcaList"]:
    add(p,"primitive","Primitives",doc="Primitive type.")
add("OcaDB","typedef","Datatypes",parent="OcaFloat32",doc="Decibel value.")
add("OcaMuteState","enum","Datatypes",attrs=[A("Muted",initial="1"),A("Unmuted",initial="2")],doc="Caf@E9@ state of a mute.")
add("OcaPair","struct","Datatypes",attrs=[A("Left","OcaUint16",style="1"),A("Right","OcaList<OcaDB>",style="2")])
add("OcaFlags","bitset","Datatypes",parent="OcaBitSet16",attrs=[A("A",initial="1"),A("B",initial="2")])
add("OcaRoot","root","Control Classes",abstract=True,tags=["1"],doc="Root of the sample hierarchy.",
    attrs=[A("ClassID","OcaClassID",initial="1",style="01p01"),A("ClassVersion","OcaClassVersionNumber",initial="1",style="01p02"),
           A("Role","OcaString",style="01p05")],
    ops=[O("GetRole","01m05",[R("OcaStatus"),P("Role","OcaString","out")],doc="Gets the role."),O("PropertyChanged","01e01",[])])
add("OcaMute","controlClass","Control Classes",tags=["1.2"],parent="OcaRoot",
    attrs=[A("ClassID","OcaClassID",initial="1.2",style="01p01"),A("ClassVersion","OcaClassVersionNumber",initial="2",style="01p02"),
           A("State","OcaMuteState",style="02p01")],
    ops=[O("GetState","02m01",[R("OcaStatus"),P("State","OcaMuteState","out")]),
         O("SetState","02m02 ",[R("OcaStatus"),P("State","OcaMuteState","in")]),
         O("OldThing","02m03 d:3",[R("OcaStatus")])])
# A typedef of a generic: its argument is in the Generalization connector.
add("OcaDBList","typedef","Datatypes",parent="OcaList",args=[("DT","OcaDB")])
# The width of a bitset is given by its parent.
add("OcaBitSet16","typedef","Datatypes",parent="OcaUint16")
byname={c["name"]:c for c in C}
def esc(s): return s.replace("&","&amp;").replace("<","&lt;").replace(">","&gt;").replace('"',"&quot;")
L=['<?xml version="1.0" encoding="windows-1252"?>',
'<xmi:XMI xmi:version="2.1" xmlns:uml="http://schema.omg.org/spec/UML/2.1" xmlns:xmi="http://schema.omg.org/spec/XMI/2.1">',
'\t<xmi:Documentation exporter="Test Fixture" exporterVersion="1.0"/>',
'\t<uml:Model xmi:type="uml:Model" name="Test_Model" visibility="public">',
'\t\t<packagedElement xmi:type="uml:Package" xmi:id="EAPK_00000001" name="Mini" visibility="public">']
pkgs=[]
for c in C:
    if c["pkg"] not in pkgs: pkgs.append(c["pkg"])
pid={p:"EAPK_%08X"%(i+2) for i,p in enumerate(pkgs)}
for p in pkgs:
    L.append('\t\t\t<packagedElement xmi:type="uml:Package" xmi:id="%s" name="%s" visibility="public">'%(pid[p],esc(p)))
    for c in C:
        if c["pkg"]!=p: continue
        L.append('\t\t\t\t<packagedElement xmi:type="uml:Class" xmi:id="%s" name="%s" visibility="public"%s>'%(c["id"],c["name"],' isAbstract="true"' if c["abs"] else ""))
        for i,o in enumerate(c["ops"]):
            oid="EAID_OP%02d%04d"%(C.index(c),i)
            o["id"]=oid
            L.append('\t\t\t\t\t<ownedOperation xmi:id="%s" name="%s" visibility="public">'%(oid,o["name"]))
            for j,pa in enumerate(o["params"]):
                pa["id"]=("EAID_RT000000_"+oid) if pa["dir"]=="return" else "EAID_PA%02d%02d%04d"%(C.index(c),j,i)
                if pa["dir"]!="return" or True:
                    L.append('\t\t\t\t\t\t<ownedParameter xmi:id="%s" name="%s" direction="%s"/>'%(pa["id"],pa["name"],pa["dir"]))
            L.append('\t\t\t\t\t</ownedOperation>')
        if c["parent"]:
            L.append('\t\t\t\t\t<generalization xmi:type="uml:Generalization" xmi:id="EAID_GEN%s" general="%s"/>'%(c["id"][5:13],byname[c["parent"]]["id"]))
        L.append('\t\t\t\t</packagedElement>')
    L.append('\t\t\t</packagedElement>')
L+=['\t\t</packagedElement>','\t</uml:Model>','\t<xmi:Extension extender="Test Fixture" extenderID="1.0">','\t\t<elements>']
for p in pkgs:
    L.append('\t\t\t<element xmi:idref="%s" xmi:type="uml:Package" name="%s" scope="public"/>'%(pid[p],p))
for c in C:
    L.append('\t\t\t<element xmi:idref="%s" xmi:type="uml:Class" name="%s" scope="public">'%(c["id"],c["name"]))
    L.append('\t\t\t\t<model package="%s" tpos="0"/>'%pid[c["pkg"]])
    d=' documentation="%s"'%esc(c["doc"]) if c["doc"] else ""
    L.append('\t\t\t\t<properties%s sType="Class" scope="public" stereotype="%s" isAbstract="%s"/>'%(d,c["st"],"true" if c["abs"] else "false"))
    L.append('\t\t\t\t<tags>')
    for t in c["tags"]: L.append('\t\t\t\t\t<tag xmi:id="EAID_TAG%s" name="ClassID" value="%s"/>'%(c["id"][5:13],t))
    L.append('\t\t\t\t\t<tag xmi:id="EAID_TTL%s" name="Title" value="Sample title"/>'%c["id"][5:13])
    L.append('\t\t\t\t</tags>')
    L.append('\t\t\t\t<attributes>')
    for a in c["attrs"]:
        L.append('\t\t\t\t\t<attribute xmi:idref="EAID_AT%s" name="%s" scope="Public">'%(a["name"],a["name"]))
        L.append('\t\t\t\t\t\t<initial%s/>'%(' body="%s"'%esc(a["initial"]) if a["initial"] else ""))
        L.append('\t\t\t\t\t\t<documentation/>')
        L.append('\t\t\t\t\t\t<properties%s derived="0"/>'%(' type="%s"'%esc(a["type"]) if a["type"] else ""))
        L.append('\t\t\t\t\t\t<stereotype/>')
        L.append('\t\t\t\t\t\t<style%s/>'%(' value="%s"'%a["style"] if a["style"] else ""))
        L.append('\t\t\t\t\t</attribute>')
    L.append('\t\t\t\t</attributes>')
    L.append('\t\t\t\t<operations>')
    for o in c["ops"]:
        L.append('\t\t\t\t\t<operation xmi:idref="%s" name="%s" scope="Public">'%(o["id"],o["name"]))
        L.append('\t\t\t\t\t\t<stereotype/>')
        L.append('\t\t\t\t\t\t<style value="%s"/>'%o["style"])
        L.append('\t\t\t\t\t\t<documentation%s/>'%(' value="%s"'%esc(o["doc"]) if o["doc"] else ""))
        L.append('\t\t\t\t\t\t<parameters>')
        for pa in o["params"]:
            pid_=pa["id"].replace("EAID_RT000000_","EAID_RETURNID_")
            L.append('\t\t\t\t\t\t\t<parameter xmi:idref="%s" visibility="public">'%pid_)
            L.append('\t\t\t\t\t\t\t\t<properties pos="0" type="%s"/>'%pa["type"])
            L.append('\t\t\t\t\t\t\t\t<documentation/>')
            L.append('\t\t\t\t\t\t\t</parameter>')
        L.append('\t\t\t\t\t\t</parameters>')
        L.append('\t\t\t\t\t</operation>')
    L.append('\t\t\t\t</operations>')
    kids=[k for k in C if k["parent"]==c["name"]]
    if c["parent"] or kids:
        L.append('\t\t\t\t<links>')
        for k in kids:
            L.append('\t\t\t\t\t<Generalization xmi:id="EAID_LNK%s" start="%s" end="%s"/>'%(k["id"][5:13],k["id"],c["id"]))
        if c["parent"]:
            L.append('\t\t\t\t\t<Generalization xmi:id="EAID_LNK%s" start="%s" end="%s"/>'%(c["id"][5:13],c["id"],byname[c["parent"]]["id"]))
        L.append('\t\t\t\t</links>')
    L.append('\t\t\t</element>')
L.append('\t\t</elements>')
L.append('\t\t<connectors>')
for c in C:
    if not c["parent"]: continue
    L.append('\t\t\t<connector xmi:idref="EAID_LNK%s">'%c["id"][5:13])
    L.append('\t\t\t\t<properties ea_type="Generalization" direction="Source -&gt; Destination"/>')
    if c["args"]:
        L.append('\t\t\t\t<parameterSubstitutions>')
        for i,(f,a) in enumerate(c["args"]):
            L.append('\t\t\t\t\t<parameterSubstitution xmi:idref="EAID_SUB%s%02d" actualName="%s" formal="EAID_FRM%02d" formalName="%s"/>'%(c["id"][5:13],i,esc(a),i,esc(f)))
        L.append('\t\t\t\t</parameterSubstitutions>')
    L.append('\t\t\t</connector>')
L+=['\t\t</connectors>','\t</xmi:Extension>','</xmi:XMI>','']
open(out,"wb").write("\n".join(L).replace("@E9@","\xe9").encode("cp1252"))
