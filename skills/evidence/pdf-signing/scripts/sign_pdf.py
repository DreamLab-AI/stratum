"""Sign an approved PDF revision with a member-provided PKCS#12 identity."""
import argparse
import asyncio
import hashlib
import io
import math
import os
from pathlib import Path
import stat
import sys
import tempfile

from asn1crypto import tsp
from pyhanko import stamp
from pyhanko.pdf_utils import images, text
from pyhanko.pdf_utils.incremental_writer import IncrementalPdfFileWriter
from pyhanko.pdf_utils.reader import PdfFileReader
from pyhanko.sign import signers, timestamps
from pyhanko.sign.fields import SigFieldSpec, SigSeedSubFilter, append_signature_field
from pyhanko.sign.validation import validate_pdf_signature
from pyhanko.sign.validation.status import SignatureCoverageLevel
from pyhanko_certvalidator import ValidationContext
import requests


class MemberTimestamp(timestamps.HTTPTimeStamper):
    """Only contact the chosen service. Do not follow POST redirects."""

    async def async_request_tsa_response(self, req):
        def request():
            with requests.post(self.url, data=req.dump(), headers=self.request_headers(),
                               allow_redirects=False, timeout=15, stream=True) as reply:
                mime = reply.headers.get("Content-Type", "").split(";")[0].strip()
                if reply.status_code != 200 or mime != "application/timestamp-reply":
                    raise ValueError("Timestamp service refused the request")
                data = reply.raw.read(1024 * 1024 + 1)
                if len(data) > 1024 * 1024:
                    raise ValueError("Oversized timestamp reply")
                return tsp.TimeStampResp.load(data, strict=True)
        return await asyncio.to_thread(request)


def secret(path):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(fd)
        if (not stat.S_ISREG(info.st_mode) or info.st_mode & 0o077
                or info.st_uid != os.geteuid() or info.st_nlink != 1):
            raise ValueError("Use private regular credential files owned by this user (mode 0400 or 0600)")
        data = stream.read(4 * 1024 * 1024 + 1)
        if not data or len(data) > 4 * 1024 * 1024:
            raise ValueError("Missing or oversized signing credential")
        return data


def placement(writer, page, pos):
    count = int(writer.root["/Pages"]["/Count"])
    if not 0 <= page <= count:
        raise ValueError("Stamp page is out of range")
    index = (page or count) - 1
    ref, _ = writer.find_page_for_modification(index)
    obj = ref.get_object()
    bounds = None
    for _ in range(64):
        if "/CropBox" in obj:
            bounds = obj["/CropBox"]
            break
        if bounds is None and "/MediaBox" in obj:
            bounds = obj["/MediaBox"]
        if "/Parent" not in obj:
            break
        obj = obj["/Parent"]
    x, y, right, top = map(float, bounds)
    box = list(map(float, pos.split(","))) if pos else [x+18, y+18, min(x+298, right-18), y+78]
    a, b, c, d = box
    if not all(map(math.isfinite, box)) or not (x <= a < c <= right and y <= b < d <= top):
        raise ValueError("Stamp must be inside the page")
    return index, tuple(box)


def sign(args):
    if not args.input.is_file() or args.output.suffix.lower() != ".pdf":
        raise ValueError("Choose a regular input and new PDF destination")
    if os.path.lexists(args.output):
        raise FileExistsError("Output already exists")
    data = args.input.read_bytes()
    if hashlib.sha256(data).hexdigest() != args.sha256.lower():
        raise ValueError("Input differs from the approved SHA-256 digest")
    writer = IncrementalPdfFileWriter(io.BytesIO(data))
    style = None
    if args.invisible:
        if args.image or args.pos or args.page:
            raise ValueError("Invisible signatures cannot specify stamp options")
    else:
        index, box = placement(writer, args.page, args.pos)
        append_signature_field(writer, SigFieldSpec(args.field, on_page=index, box=box))
        style = stamp.TextStampStyle(
            stamp_text="Signed by %(signer)s\n%(reason)s\n%(location)s\n%(ts)s",
            text_box_style=text.TextBoxStyle(font_size=8),
            background=images.PdfImage(str(args.image)) if args.image else None)
    password = secret(args.passfile).rstrip(b"\r\n")
    if not password:
        raise ValueError("Empty passphrase")
    signer = signers.SimpleSigner.load_pkcs12_data(secret(args.p12), [], passphrase=password)
    timestamp = MemberTimestamp("https://timestamp.digicert.com") if args.timestamp else None
    metadata = signers.PdfSignatureMetadata(
        field_name=args.field, reason=args.reason, location=args.location,
        subfilter=SigSeedSubFilter.PADES, md_algorithm="sha256")
    operation = signers.PdfSigner(metadata, signer=signer, stamp_style=style, timestamper=timestamp)
    with tempfile.TemporaryDirectory(dir=args.output.parent) as tmp:
        pending = Path(tmp) / "pending.pdf"
        with pending.open("x+b") as stream:
            os.fchmod(stream.fileno(), 0o600)
            operation.sign_pdf(writer, output=stream, appearance_text_params={
                "reason": args.reason, "location": args.location})
            stream.seek(0)
            signature = PdfFileReader(stream).embedded_signatures[-1]
            # Check the new revision against the supplied identity only. No external trust claim.
            context = ValidationContext(trust_roots=[signer.signing_cert], allow_fetching=False)
            status = validate_pdf_signature(signature, signer_validation_context=context)
            if (not status.intact or not status.valid or signature.signer_cert.dump() != signer.signing_cert.dump()
                    or status.coverage != SignatureCoverageLevel.ENTIRE_FILE):
                raise ValueError("Signature integrity or coverage check failed")
            if timestamp and not (status.timestamp_validity and status.timestamp_validity.valid
                                  and status.timestamp_validity.intact):
                raise ValueError("Timestamp integrity check failed")
        os.link(pending, args.output)
    print("Signed revision checked. Verify identity, trust and any timestamp independently.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("input", type=Path)
    parser.add_argument("-o", "--output", required=True, type=Path)
    parser.add_argument("--sha256", required=True, help="Digest of the approved input")
    parser.add_argument("--p12", required=True, type=Path)
    parser.add_argument("--passfile", required=True, type=Path)
    parser.add_argument("--reason", required=True)
    parser.add_argument("--location", default="")
    parser.add_argument("--field", default="Signature")
    parser.add_argument("--page", type=int, default=0, help="1-based, 0 selects last")
    parser.add_argument("--pos", help="x1,y1,x2,y2 in PDF points")
    parser.add_argument("--image", type=Path)
    parser.add_argument("--invisible", action="store_true")
    parser.add_argument("--timestamp", action="store_true", help="Request an external DigiCert timestamp")
    args = parser.parse_args()
    try:
        sign(args)
    except (OSError, ValueError) as error:
        print(error, file=sys.stderr)
        return 1
    except Exception as error:
        print(f"Signing failed ({type(error).__name__})", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
