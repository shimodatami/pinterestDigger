"""Rebuild local CLIP text anchors; no text model or tokenizer needed at runtime."""

import hashlib
import json
import sys
from pathlib import Path
import numpy as np
import onnxruntime as ort
from tokenizers import Tokenizer

# Group ids only disambiguate related phrases; they never determine a penalty.
PROMPTS = """auto|Cars|Sports cars|a sports car, supercar, luxury car on the road
auto|Cars|Street scenes|a photograph of a car parked on a street
auto|Cars|Classic cars|a vintage classic automobile
auto|Cars|Racing|race cars and motorsports
auto|Cars|Interiors and details|the interior dashboard wheels or headlights of a car
formal|Ceremonies|Royal events|the Japanese imperial family attending an official ceremony
formal|Ceremonies|Court dress|royalty in formal dress at a royal event, hats, pearls and suits
formal|Ceremonies|Official visits|Japanese dignitaries greeting the public at an official visit
formal|Ceremonies|Group photos|a formal state ceremony with a group of officials in suits
portrait|Portraits|Close-ups|a close up portrait of a face
portrait|Portraits|Outdoors|a candid outdoor portrait of a woman
portrait|Portraits|Studio|a studio portrait of a man or woman
fashion|Fashion|Street style|street fashion outfits
fashion|Fashion|Dresses and gowns|a fashion model wearing a dress on the runway
swim|Swimwear|Beach and pool|a swimsuit fashion photo at a beach or swimming pool
wedding|Weddings|Couples|a wedding, bride and groom
crowd|People|Street crowds|people in a busy street, everyday life
family|Family|Group photos|a casual family photo at home
stage|Stage|Live music|a concert musician or dancer on stage
sport|Sports|Games and competitions|an athlete playing sports in a sports match
screen|Film|Movie scenes|a cinematic film still from a movie
bike|Motorcycles|Motorbikes|a motorcycle or motorbike
cycle|Bicycles|Cycling|a bicycle and cycling
rail|Rail|Trains and tracks|a train on railway tracks
flight|Aviation|Planes and airports|an airplane flying or at an airport
boat|Boats|Ships and harbors|a ship or boat at sea
machine|Machinery|Industry and tools|industrial machinery and tools
city|Cities|Buildings and streets|an urban street scene, cityscape and buildings
architecture|Architecture|Exteriors|the exterior facade of a building, architecture
interior|Interiors|Rooms and furniture|interior design with furniture in a room
land|Landscapes|Mountains and forests|a mountain landscape with trees and forest
sea|Waterscapes|Coasts, rivers and lakes|scenic views of a beach, ocean, river or lake
sky|Skies|Clouds and sunsets|clouds and sunset in the sky
plant|Plants|Flowers and foliage|flowers and green plants
animal|Animals|Dogs and cats|pet dogs and cats
animal|Animals|Wildlife and birds|a wild animal or bird in nature
food|Food|Meals and drinks|food, meals and drinks
object|Products|Still life|a product photograph of everyday objects on a plain background
graphics|Graphics|Type and posters|typography graphic design posters, text and logos
art|Painting|Paint and watercolor|an oil or watercolor painting
anime|Anime and manga|Characters|anime manga character illustration
illustration|Illustration|Characters|a digital character illustration, concept art
illustration|Illustration|Scenery|illustrated scenery, environment concept artwork
sketch|Line art|Sketches|a black and white pencil sketch drawing
abstract|Abstract|Colors and patterns|an abstract pattern or color texture
other|Other|Unclear subject|a blank solid color image"""


def main(folder):
    model = folder / "pd-text.onnx"
    vocab = folder / "pd-tokenizer.json"
    assert (
        hashlib.sha256(model.read_bytes()).hexdigest()
        == "73baab855d406190da9faa498cfedf65f15cf309f4cc7385b7b032e6d08e5c3a"
    )
    assert (
        hashlib.sha256(vocab.read_bytes()).hexdigest()
        == "f7f3b7af117d467b58374797691a6438d3e6b9e9cef800dfd5dced7f697a90cd"
    )
    tok = Tokenizer.from_file(str(vocab))
    opt = ort.SessionOptions()
    opt.intra_op_num_threads = 2
    net = ort.InferenceSession(str(model), opt, providers=["CPUExecutionProvider"])
    rows = []
    for line in PROMPTS.splitlines():
        key, group, detail, text = line.split("|")
        vecs = []
        for prompt in (text, "a photo of " + text, "a picture of " + text):
            vec = net.run(
                None, {"input_ids": np.array([tok.encode(prompt).ids], dtype=np.int64)}
            )[0][0]
            vecs.append(vec / np.linalg.norm(vec))
        v = np.mean(vecs, axis=0)
        assert len(v) == 512
        rows.append(
            [
                key,
                group,
                detail,
                np.rint(v / np.linalg.norm(v) * 10000).astype(int).tolist(),
            ]
        )
    Path("assets/subjects.json").write_text(
        json.dumps(rows, ensure_ascii=False, separators=(",", ":")), encoding="utf8"
    )
    print(len(rows), "anchors")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
