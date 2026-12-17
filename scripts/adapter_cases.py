#!/usr/bin/env python3
# Gap: replays integer series, overlapping folds and bounded pymoo evidence through py/*_facts.py in an adapter environment; no off-the-shelf tool exercises these fact extractors end to end.
# Upstream: https://github.com/astral-sh/uv
# Run with the adapter interpreter from the repository root: "${ADAPTER_PYTHON:-python3}" -B scripts/adapter_cases.py
import json, pathlib, subprocess, sys, tempfile
with tempfile.TemporaryDirectory() as tmp:
    def measure(tool, body):
        path=pathlib.Path(tmp)/"adapter.py"
        path.write_text(body)
        result=subprocess.run([sys.executable,"-B",f"py/{tool}_facts.py",str(path)],capture_output=True,text=True,check=False)
        assert result.returncode in (0,2),result.stderr
        return json.loads(result.stdout)
    panel="import pandas as pd\ndef series(): return dict(data=pd.DataFrame(dict(unique_id=['a']*8,ds=[1,0,2,3,4,5,7,8],y=range(8)))%s)"
    series=measure("series",panel%",freq=1")["series"][0]
    identifier=measure("series",panel%"")["series"][0]
    for fields,expected in [("",[]),(",region='west',weather=range(8)",["weather"])]:
        measured=measure("series",panel.replace("y=range(8)","y=range(8)"+fields)%",freq=1")
        assert measured["varying_columns"]==expected,measured
    overlap=measure("model","from sklearn.linear_model import Ridge\nimport numpy as np\ndef models(): return [dict(estimator=Ridge(),X=np.arange(10).reshape(-1,1),y=np.arange(10),scorer='neg_mean_absolute_error',folds=[dict(id='1',fit=[0,1,2,3],calibration=[4,5,6],validation=[4,5,6,7])])]")
    solver=measure("solver","from pymoo.algorithms.moo.nsga2 import NSGA2\nfrom pymoo.problems import get_problem\ndef problems(): return dict(zdt1=dict(library='pymoo',problem=get_problem('zdt1'),algorithm=NSGA2(pop_size=40),termination=('n_gen',30),seed=1,reference_point=[1.2,11]))")
    facts=solver["problems"][0]["facts"]
    assert series["is_time_series"] and not identifier["is_time_series"],series
    assert series["gaps"]["missing"]==series["gaps"]["out_of_order"]==1
    assert all(role in overlap["error"] for role in ["calibration","validation"]),overlap
    assert facts["pymoo-constraint-violation"]["value"]["maximum"]==0
    assert len(facts["constraint-binding-hints"]["value"])<=30
