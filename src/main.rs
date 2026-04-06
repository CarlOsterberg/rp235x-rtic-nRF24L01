#![no_std]
#![no_main]

pub mod constants;
mod nrf24l01;
pub mod type_defs;

use crate::constants::*;
use crate::nrf24l01::*;
use crate::type_defs::*;
use defmt_rtt as _;
use fugit::RateExtU32;
use heapless::String;
use panic_probe as _;
use rp235x_hal::{
    self as hal, Clock,
    clocks::init_clocks_and_plls,
    sio::Sio,
    uart::{DataBits, StopBits, UartConfig},
    watchdog::Watchdog,
};
use rtic_monotonics::rp235x::prelude::*;

rp235x_timer_monotonic!(Mono);

/// Tell the Boot ROM about our application
#[unsafe(link_section = ".start_block")]
#[used]
pub static IMAGE_DEF: hal::block::ImageDef = hal::block::ImageDef::secure_exe();

/// Program metadata for `picotool info`
#[unsafe(link_section = ".bi_entries")]
#[used]
pub static PICOTOOL_ENTRIES: [rp235x_hal::binary_info::EntryAddr; 5] = [
    rp235x_hal::binary_info::rp_cargo_bin_name!(),
    rp235x_hal::binary_info::rp_cargo_version!(),
    rp235x_hal::binary_info::rp_program_description!(c"RP2350 RTIC nRF24L01"),
    rp235x_hal::binary_info::rp_cargo_homepage_url!(),
    rp235x_hal::binary_info::rp_program_build_attribute!(),
];

#[rtic::app(device = rp235x_hal::pac, peripherals = true, dispatchers = [TIMER0_IRQ_1])]
mod app {
    use super::*;
    use embedded_hal::spi::MODE_0;
    use rp235x_hal::gpio::bank0::*;
    use rp235x_hal::gpio::*;
    use rtic_sync::{channel::*, make_channel};

    #[shared]
    struct Shared {
        nrf24l01: NRF24L01,
    }

    #[local]
    struct Local {
        uart_rx: UartRx,
        interrupt: InterruptPin,
        buffer: [u8; UART_READER_CAPACITY],
        msg_q_sender: Sender<'static, u8, MSG_Q_CAPACITY>,
        msg_q_receiver: Receiver<'static, u8, MSG_Q_CAPACITY>,
        uart_tx: UartTx,
        string: String<64>,
    }

    #[init]
    fn init(mut ctx: init::Context) -> (Shared, Local) {
        Mono::start(ctx.device.TIMER0, &mut ctx.device.RESETS);
        let mut watchdog = Watchdog::new(ctx.device.WATCHDOG);

        let clocks = init_clocks_and_plls(
            EXTERNAL_XTAL_FREQ_HZ,
            ctx.device.XOSC,
            ctx.device.CLOCKS,
            ctx.device.PLL_SYS,
            ctx.device.PLL_USB,
            &mut ctx.device.RESETS,
            &mut watchdog,
        )
        .ok()
        .unwrap();

        let sio = Sio::new(ctx.device.SIO);

        let pins = Pins::new(
            ctx.device.IO_BANK0,
            ctx.device.PADS_BANK0,
            sio.gpio_bank0,
            &mut ctx.device.RESETS,
        );

        let uart_pins = (
            pins.gpio0.into_function::<FunctionUart>(),
            pins.gpio1.into_function::<FunctionUart>(),
        );

        let mut uart =
            hal::uart::UartPeripheral::new(ctx.device.UART0, uart_pins, &mut ctx.device.RESETS)
                .enable(
                    UartConfig::new(BAUD_RATE.Hz(), DataBits::Eight, None, StopBits::One),
                    clocks.peripheral_clock.freq(),
                )
                .unwrap();
        uart.enable_rx_interrupt();
        let (uart_rx, uart_tx) = uart.split();

        let sck = pins.gpio2.into_function::<FunctionSpi>();
        let tx = pins.gpio3.into_function::<FunctionSpi>(); // MOSI
        let rx = pins.gpio4.into_function::<FunctionSpi>(); // MISO
        let spi_pin_layout = (tx, rx, sck);
        let spi: Spi = hal::Spi::new(ctx.device.SPI0, spi_pin_layout).init(
            &mut ctx.device.RESETS,
            125_000_000u32.Hz(),
            SPI_FREQ_HZ.Hz(),
            MODE_0,
        );

        let nrf_ce = pins.gpio7.into_push_pull_output();
        let nrf_csn = pins.gpio5.into_push_pull_output();

        let mut nrf24l01 = NRF24L01::new(spi, nrf_ce, nrf_csn);
        nrf24l01.init();
        let status = nrf24l01.read_status();
        defmt::info!("STATUS after init: {:#010b}", status);

        defmt::info!("nrf24l01 initiated");
        uart_tx.write_full_blocking("nrf24l01 initiated\r\n".as_bytes());

        // Enable the interrupts on this pin to allow nrf chip to signal us.
        let interrupt = pins.gpio6.into_pull_down_input();
        interrupt.set_interrupt_enabled(Interrupt::EdgeLow, true);

        let buffer: [u8; UART_READER_CAPACITY] = [0; UART_READER_CAPACITY];

        let (msg_q_sender, msg_q_receiver) = make_channel!(u8, MSG_Q_CAPACITY);

        nrf_tx::spawn().ok();

        let string: String<64> = String::new();

        (
            Shared { nrf24l01 },
            Local {
                uart_rx,
                interrupt,
                buffer,
                msg_q_sender,
                msg_q_receiver,
                string,
                uart_tx
            },
        )
    }

    #[idle]
    fn idle(_: idle::Context) -> ! {
        loop {
            cortex_m::asm::wfi();
        }
    }

    /// Triggered by nRF24L01 IRQ pin going low (RX_DR, TX_DS, or MAX_RT).
    /// Spawns the nrf_comms thread.
    #[task(binds = IO_IRQ_BANK0, local = [interrupt], priority = 3)]
    fn gpio_irq(ctx: gpio_irq::Context) {
        let local = ctx.local;
        if local.interrupt.interrupt_status(Interrupt::EdgeLow) {
            local.interrupt.clear_interrupt(Interrupt::EdgeLow);
            match nrf_comms::spawn() {
                Ok(_) => {}
                Err(_) => defmt::warn!("nrf_comms spawn failed - already running"),
            }
        } else {
            defmt::error!("gpio_irq fired but no EdgeLow on interrupt pin");
        }
    }

    #[task(local = [uart_tx], shared = [nrf24l01], priority = 1)]
    async fn nrf_comms(mut ctx: nrf_comms::Context) {
        ctx.shared.nrf24l01.lock(|nrf24l01| {
            let status = nrf24l01.read_status();
            nrf24l01.clear_interrupts();
            match nrf24l01.get_state() {
                State::Receiver => {
                    let payload = nrf24l01.read_payload();
                    ctx.local
                        .uart_tx
                        .write_full_blocking("Received ".as_bytes());
                    ctx.local.uart_tx.write_full_blocking(&payload);
                    ctx.local.uart_tx.write_full_blocking("\r\n".as_bytes());
                }
                State::Transmitter => {
                    if status & 0x20 != 0 {
                        // TX_DS - packet sent successfully
                        nrf24l01.set_receiver_mode();
                        ctx.local
                            .uart_tx
                            .write_full_blocking("Transmit successful\r\n".as_bytes());
                    } else if status & 0x10 != 0 {
                        // MAX_RT - transmission failed, must flush TX FIFO
                        nrf24l01.send_command(CMD_FLUSH_TX);
                        nrf24l01.set_receiver_mode();
                        ctx.local
                            .uart_tx
                            .write_full_blocking("Transmit failed (MAX_RT)\r\n".as_bytes());
                    }
                }
                State::Standby => nrf24l01.init(),
            }
        });
    }

    /// Handles incoming UART bytes.
    #[task(binds = UART0_IRQ, priority = 2, local = [uart_rx, msg_q_sender, buffer])]
    fn uart_rx_int(ctx: uart_rx_int::Context) {
        let res = ctx.local.uart_rx.read_raw(ctx.local.buffer);
        match res {
            Ok(chars) => {
                for i in 0..chars {
                    ctx.local
                        .msg_q_sender
                        .try_send(ctx.local.buffer[i])
                        .unwrap();
                }
            }
            _ => {}
        }
    }

    #[task(local = [msg_q_receiver], shared = [nrf24l01], priority = 1)]
    async fn nrf_tx(mut ctx: nrf_tx::Context) {
        loop {
            match ctx.local.msg_q_receiver.recv().await {
                Ok(byte) => {
                    if matches!(byte, 48 | 49 | 50 | 51 | 52 | 53 | 54 | 55 | 56 | 57) {
                        let payload: [u8; 32] = [byte; 32];
                        ctx.shared.nrf24l01.lock(|nrf24l01| {
                            nrf24l01.transmit(&payload);
                        });
                    }
                }
                Err(_) => {
                    defmt::error!("nrf_tx msg q failed");
                }
            }
        }
    }
}

// End of file
