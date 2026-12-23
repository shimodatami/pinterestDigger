"""Rebuild local CLIP text anchors; no text model or tokenizer needed at runtime."""

import hashlib
import json
import sys
from pathlib import Path
import numpy as np
import onnxruntime as ort
from tokenizers import Tokenizer

# Group ids only disambiguate related phrases; they never determine a penalty.
PROMPTS = """auto|自動車|スポーツカー|a sports car, supercar, luxury car on the road
auto|自動車|街や道路の車|a photograph of a car parked on a street
auto|自動車|クラシックカー|a vintage classic automobile
auto|自動車|カーレース|race cars and motorsports
auto|自動車|内装・ディテール|the interior dashboard wheels or headlights of a car
formal|式典・公務|皇室・王室の行事|the Japanese imperial family attending an official ceremony
formal|式典・公務|宮廷の正装|royalty in formal dress at a royal event, hats, pearls and suits
formal|式典・公務|公式訪問・挨拶|Japanese dignitaries greeting the public at an official visit
formal|式典・公務|式典の集合写真|a formal state ceremony with a group of officials in suits
portrait|人物のポートレート|顔のクローズアップ|a close up portrait of a face
portrait|人物のポートレート|屋外の人物|a candid outdoor portrait of a woman
portrait|人物のポートレート|スタジオ撮影|a studio portrait of a man or woman
fashion|ファッション|街のコーディネート|street fashion outfits
fashion|ファッション|ドレス・衣装|a fashion model wearing a dress on the runway
swim|水着・リゾート|海辺やプールの人物|a swimsuit fashion photo at a beach or swimming pool
wedding|結婚式|ウェディング写真|a wedding, bride and groom
crowd|人々の日常|街頭・群衆|people in a busy street, everyday life
family|家族・日常|記念写真|a casual family photo at home
stage|舞台・音楽|ライブ・演奏|a concert musician or dancer on stage
sport|スポーツ|試合・競技|an athlete playing sports in a sports match
screen|映像|映画のワンシーン|a cinematic film still from a movie
bike|二輪車|バイク|a motorcycle or motorbike
cycle|自転車|サイクリング|a bicycle and cycling
rail|鉄道|列車・線路|a train on railway tracks
flight|航空機|飛行機・飛行場|an airplane flying or at an airport
boat|船舶|船・港|a ship or boat at sea
machine|機械|工業・工具|industrial machinery and tools
city|都市風景|建物と街路|an urban street scene, cityscape and buildings
architecture|建築|建物の外観|the exterior facade of a building, architecture
interior|インテリア|室内・家具|interior design with furniture in a room
land|自然風景|山・森|a mountain landscape with trees and forest
sea|水辺の風景|海・川・湖|scenic views of a beach, ocean, river or lake
sky|空|雲・夕景|clouds and sunset in the sky
plant|植物|花・葉|flowers and green plants
animal|動物|犬や猫|pet dogs and cats
animal|動物|野生動物・鳥|a wild animal or bird in nature
food|食べ物|料理・飲み物|food, meals and drinks
object|雑貨・製品|物撮り|a product photograph of everyday objects on a plain background
graphics|グラフィック|文字・ポスター|typography graphic design posters, text and logos
art|絵画|絵具・水彩|an oil or watercolor painting
anime|アニメ・漫画|キャラクター画|anime manga character illustration
illustration|イラスト|人物の絵|a digital character illustration, concept art
illustration|イラスト|背景画|illustrated scenery, environment concept artwork
sketch|線画|スケッチ|a black and white pencil sketch drawing
abstract|抽象表現|色・模様|an abstract pattern or color texture
other|その他|単色・判別困難|a blank solid color image"""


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
