import logoUrl from "../assets/logo.png";

export function Logo({ size = 36 }: { size?: number }) {
  return (
    <img
      src={logoUrl}
      width={size}
      height={size}
      alt="Beamshare"
      style={{ width: size, height: size }}
      className="shrink-0 select-none rounded-xl object-contain shadow-sm shadow-blue-500/15"
      draggable={false}
    />
  );
}
